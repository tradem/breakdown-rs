// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::ai::schedule_apply::{created_now, derive_id, recover_version};
use crate::ai::workers::apply_worker::{
    ApplyWorker, BeatAttempt, BeatDispatch, ChainStep, Figure, OUTFIT_CREATED, OUTFIT_NOTED,
    OutfitChainOutcome, OutfitDispatch, OutfitPieceDispatch, PieceChainOutcome, PieceDispatch,
    PiecePhases, UuidVersion, is_infra_outage, ordinal_of, outfit_name, piece_name,
};
use breakdown_core::ai::{
    AiImportJobId, AiImportMapping, AiImportMappingRepository, AiImportQueue, CharacterApplyPlan,
    PRIMARY_ORDINAL, UnappliedOutfitReason, character_mapping_ref, mapping_kind,
};
use breakdown_core::character::commands::CreateCharacter;
use breakdown_core::character::ports::CharacterCommands;
use breakdown_core::episode::ports::EpisodeCommands;
use breakdown_core::error::DomainError;
use breakdown_core::error_registry::{SCENE_CHARACTER_ALREADY_ASSIGNED, SCENE_VALIDATION};
use breakdown_core::outfit::commands::{AddPieceToOutfit, CreateOutfit, UpdateOutfitNotes};
use breakdown_core::outfit::ports::OutfitCommands;
use breakdown_core::piece::commands::{CreatePiece, SetPieceCategory, UpdatePieceNotes};
use breakdown_core::piece::ports::PieceCommands;
use breakdown_core::scene::commands::{AddOutfitBeat, AssignCharacter};
use breakdown_core::scene::ports::SceneCommands;
use breakdown_core::scene_shoot::ports::SceneShootCommands;
use breakdown_core::season::ports::SeasonRepository;
use breakdown_core::shared::{AggregateVersion, ProjectId, SeasonId, UserId};
use breakdown_core::shooting_day::ports::ShootingDayCommands;
use std::collections::HashMap;
use uuid::Uuid;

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
    /// Resolve the figure one draft row names to an aggregate id, creating it on
    /// first sight. Returns whether this call appended a `CharacterCreated`.
    ///
    /// The lookup key is the figure's *identity* rather than the draft row that
    /// mentioned it, so the same name across a whole preview becomes one
    /// Character — which is what makes its costumes continuous across scenes.
    pub(in crate::ai::workers) async fn resolve_figure(
        &self,
        actor: UserId,
        preview_id: AiImportJobId,
        season_id: SeasonId,
        project_id: Option<ProjectId>,
        character: &CharacterApplyPlan,
        figures: &mut HashMap<String, Figure>,
    ) -> Result<bool, DomainError> {
        let key = character_mapping_ref(&character.identity);
        if figures.contains_key(&key) {
            return Ok(false);
        }
        // Non-audit idempotency read: a confirmed character mapping short-circuits
        // a second `CharacterCreated` for the same identity, and `project_id`
        // comes from the API-edge request rather than from this read.
        let stored = self
            .mappings
            .find(preview_id, &key, mapping_kind::CHARACTER, PRIMARY_ORDINAL) // ast-grep-ignore: cqrs-boundary
            .await?;
        if let Some(confirmed) = stored.as_ref().filter(|mapping| !mapping.is_reserved()) {
            figures.insert(
                key,
                Figure::Resolved(UuidVersion {
                    aggregate_id: confirmed.aggregate_id,
                    version: confirmed.aggregate_version,
                }),
            );
            return Ok(false);
        }
        let row = match stored {
            // A reservation from a crashed attempt: re-drive onto that id.
            Some(reserved) => reserved,
            None => {
                self.mappings
                    .reserve(AiImportMapping::reservation(
                        preview_id,
                        key.clone(),
                        mapping_kind::CHARACTER.to_owned(),
                        PRIMARY_ORDINAL,
                        derive_id(preview_id, &key, mapping_kind::CHARACTER, PRIMARY_ORDINAL),
                    ))
                    .await?
            }
        };
        let attempt = self
            .character_commands
            .create(
                actor,
                CreateCharacter {
                    id: row.aggregate_id,
                    season_id,
                    project_id,
                    // Verbatim: the script's own wording is the figure's name.
                    // `character_identity` is a matching key, never a value.
                    name: character.name.clone(),
                    // The extracted role type (issue #677): the
                    // classification the extraction read from the
                    // document's cast sections. The serde default keeps
                    // this MainCast when the document does not say
                    // otherwise — a grounded default, never an invented
                    // guess; the reviewer corrects it in the Cast screen
                    // (issue #678) when the classification was wrong.
                    category: character.category,
                },
            )
            .await;
        let outcome = match created_now(attempt) {
            Ok(outcome) => outcome,
            Err(error) => {
                if is_infra_outage(&error) {
                    return Err(error);
                }
                tracing::warn!(
                    name = %character.name,
                    error = %error,
                    "AI apply could not create a figure; its costumes are reported unapplied"
                );
                figures.insert(key, Figure::Unavailable(error.to_string()));
                return Ok(false);
            }
        };
        self.confirm(&row, outcome.version).await?;
        figures.insert(
            key,
            Figure::Resolved(UuidVersion {
                aggregate_id: row.aggregate_id,
                version: outcome.version,
            }),
        );
        Ok(outcome.appended)
    }

    /// Drive one outfit's constituent pieces into the season fundus:
    /// `CreatePiece` → optional `SetPieceCategory` → optional
    /// `UpdatePieceNotes`, confirming the mapping row after every step.
    ///
    /// Pieces are separate aggregates with their own streams, so each gets its
    /// own `piece` mapping row (addressed by the row's `draft_ref` and the
    /// ROW-FLAT piece position). `Err` is reserved for an unavailable
    /// dependency, which must fail the whole apply; a step the domain refused
    /// is reported as [`ChainStep::Refused`] so the other outfits still apply.
    pub(in crate::ai::workers) async fn apply_outfit_pieces(
        &self,
        actor: UserId,
        dispatch: OutfitPieceDispatch<'_>,
    ) -> Result<ChainStep<PieceChainOutcome>, DomainError> {
        let OutfitPieceDispatch {
            preview_id,
            season_id,
            project_id,
            row,
            outfit,
        } = dispatch;
        let mut created = 0;
        let mut piece_ids = Vec::with_capacity(outfit.pieces.len());
        for piece in &outfit.pieces {
            match self
                .apply_piece(
                    actor.clone(),
                    PieceDispatch {
                        preview_id,
                        season_id,
                        project_id,
                        row,
                        piece,
                    },
                )
                .await?
            {
                ChainStep::Done((piece_id, appended)) => {
                    if appended {
                        created += 1;
                    }
                    piece_ids.push(piece_id);
                }
                ChainStep::Refused(reason, detail) => {
                    return Ok(ChainStep::Refused(reason, detail));
                }
            }
        }
        Ok(ChainStep::Done(PieceChainOutcome { created, piece_ids }))
    }

    /// Drive one `Piece` through its version chain
    /// (`CreatePiece` → optional `SetPieceCategory` → optional
    /// `UpdatePieceNotes`), confirming the mapping row after every step.
    ///
    /// Returns the piece id and whether this call created it.
    pub(in crate::ai::workers) async fn apply_piece(
        &self,
        actor: UserId,
        dispatch: PieceDispatch<'_>,
    ) -> Result<ChainStep<(Uuid, bool)>, DomainError> {
        let PieceDispatch {
            preview_id,
            season_id,
            project_id,
            row,
            piece,
        } = dispatch;
        let ordinal = ordinal_of(piece.ordinal)?;
        let phases = PiecePhases {
            has_category: piece.category_id.is_some(),
        };
        // Non-audit idempotency read: a confirmed piece mapping means this row
        // already applied, so the chain resumes instead of re-creating the piece.
        let stored = self
            .mappings
            .find(preview_id, &row.draft_ref, mapping_kind::PIECE, ordinal) // ast-grep-ignore: cqrs-boundary
            .await?;
        let mapping = match stored {
            Some(row) => row,
            None => {
                self.mappings
                    .reserve(AiImportMapping::reservation(
                        preview_id,
                        row.draft_ref.clone(),
                        mapping_kind::PIECE.to_owned(),
                        ordinal,
                        derive_id(preview_id, &row.draft_ref, mapping_kind::PIECE, ordinal),
                    ))
                    .await?
            }
        };
        let id = mapping.aggregate_id;
        let mut version = mapping.aggregate_version;
        let mut created = false;

        if version < PiecePhases::CREATED {
            let attempt = PieceCommands::create(
                &*self.wardrobe_commands,
                actor.clone(),
                CreatePiece {
                    id,
                    name: piece_name(piece),
                    // The category is set in its own step so a crashed apply
                    // converges on the same stream: `CreatePiece` seeds the
                    // repertoire, `SetPieceCategory` classifies.
                    category_id: None,
                    season_id: Some(season_id),
                    project_id,
                },
            )
            .await;
            let outcome = match created_now(attempt) {
                Ok(outcome) => outcome,
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::PieceRejected,
                        error.to_string(),
                    ));
                }
            };
            version = outcome.version;
            created = outcome.appended;
            self.confirm(&mapping, version).await?;
        }

        if let Some(category_id) = piece.category_id
            && version < PiecePhases::CATEGORIZED
        {
            let attempt = PieceCommands::set_category(
                &*self.wardrobe_commands,
                actor.clone(),
                SetPieceCategory {
                    id,
                    category_id: Some(category_id),
                    project_id,
                    version,
                },
            )
            .await;
            match attempt {
                Ok(next) => {
                    version = next;
                    self.confirm(&mapping, version).await?;
                }
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    // A category is metadata, not the garment: the piece
                    // exists and the look can still be assembled, so the
                    // refusal is logged and the chain continues.
                    tracing::warn!(
                        piece = %id,
                        error = %error,
                        "AI apply could not set the category of a piece"
                    );
                    version = recover_version(Err(error)).unwrap_or(version);
                }
            }
        }

        if let Some(notes) = piece.notes.as_deref()
            && version < phases.notes_version()
        {
            let attempt = PieceCommands::update_notes(
                &*self.wardrobe_commands,
                actor.clone(),
                UpdatePieceNotes {
                    id,
                    notes: notes.to_owned(),
                    project_id,
                    version,
                },
            )
            .await;
            version = match recover_version(attempt) {
                Ok(version) => version,
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::NotesRejected,
                        error.to_string(),
                    ));
                }
            };
            self.confirm(&mapping, version).await?;
        }

        Ok(ChainStep::Done((id, created)))
    }

    /// Drive one `Outfit` through `CreateOutfit` (with its pieces) plus optional
    /// `UpdateOutfitNotes`, confirming the mapping row after every step.
    ///
    /// The archived-season precondition (CR-002/D2, issue #533) is checked here
    /// because the domain refuses the create: resolving it as a dispatch
    /// precondition keeps the reviewer's report honest instead of surfacing it as
    /// an aggregate validation error.
    pub(in crate::ai::workers) async fn apply_outfit(
        &self,
        actor: UserId,
        dispatch: OutfitDispatch<'_>,
    ) -> Result<ChainStep<OutfitChainOutcome>, DomainError> {
        let OutfitDispatch {
            preview_id,
            season_id,
            project_id,
            row,
            outfit,
            character_id,
            piece_ids,
            season_archived,
        } = dispatch;
        let ordinal = ordinal_of(outfit.ordinal)?;
        // A selected gap row carries its own kind: its ordinal is the figure's
        // draft position, so sharing the extracted rows' namespace could collide.
        let kind = if outfit.from_continuity_selection {
            mapping_kind::OUTFIT_CONTINUITY
        } else {
            mapping_kind::OUTFIT
        };
        // Non-audit idempotency read: a confirmed outfit mapping means this row
        // already applied, so the chain resumes instead of re-creating the outfit.
        let stored = self
            .mappings
            .find(preview_id, &row.draft_ref, kind, ordinal) // ast-grep-ignore: cqrs-boundary
            .await?;
        let mapping = match stored {
            Some(row) => row,
            None => {
                self.mappings
                    .reserve(AiImportMapping::reservation(
                        preview_id,
                        row.draft_ref.clone(),
                        kind.to_owned(),
                        ordinal,
                        derive_id(preview_id, &row.draft_ref, kind, ordinal),
                    ))
                    .await?
            }
        };
        let id = mapping.aggregate_id;
        let mut version = mapping.aggregate_version;
        let mut created = false;
        // Whether the notes phase is still owed, judged from the mapping BEFORE
        // the recovery loop below can push the stream past `OUTFIT_NOTED` by
        // re-adding missing pieces. Reading the live `version` after the loop
        // would conclude "notes already written" and drop them silently.
        let notes_pending = version < OUTFIT_NOTED;

        if version < OUTFIT_CREATED {
            // `get_or_try_init` makes the read initialize-exactly-once even when
            // several rows reach their first outfit at the same time; an outage
            // is returned (never cached) so the run aborts as before.
            let archived = *season_archived
                .get_or_try_init(|| async {
                    // CR-002/D2: non-audit dispatch precondition (refuse outfit
                    // creation on an archived season; `project_id` comes from
                    // the API edge request, AGENTS.md §1).
                    match self
                        .season_repo
                        .find_by_id(season_id.0) // ast-grep-ignore: cqrs-boundary
                        .await
                    {
                        Ok(season) => Ok(Some(season.archived)),
                        Err(error) if is_infra_outage(&error) => Err(error),
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                season = %season_id.0,
                                "AI apply could not resolve the target season; every outfit step will be refused",
                            );
                            Ok(None)
                        }
                    }
                })
                .await?;
            match archived {
                Some(true) => {
                    tracing::info!(
                        season = %season_id.0,
                        "AI apply refused the outfit step: the target season is archived"
                    );
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::BindingRejected,
                        DomainError::conflict("target season is archived").to_string(),
                    ));
                }
                Some(false) => {}
                None => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::BindingRejected,
                        DomainError::conflict("target season could not be resolved").to_string(),
                    ));
                }
            }
            let attempt = OutfitCommands::create(
                &*self.wardrobe_commands,
                actor.clone(),
                CreateOutfit {
                    id,
                    character_id,
                    name: outfit_name(outfit),
                    piece_ids: piece_ids.clone(),
                    project_id,
                },
            )
            .await;
            match attempt {
                Ok((_, next)) => {
                    version = next;
                    created = true;
                }
                // A crash between the create and its confirm — or a retry that
                // lost its mapping write — lands here: the stream exists, so
                // re-add any piece it is missing instead of creating it again.
                Err(DomainError::VersionConflict { current, .. })
                    if current != AggregateVersion(0) =>
                {
                    tracing::info!(
                        current = current.0,
                        "recovered an AI apply outfit from its own reserved stream"
                    );
                    // Each successful `AddPieceToOutfit` appends an event and
                    // advances the stream, so the NEXT call must use the version
                    // the previous one reached — dispatching them all at
                    // `current` made every call after the first a version
                    // conflict that was logged and swallowed: those pieces were
                    // never added, and the mapping then confirmed a stale version
                    // that also lost the notes below.
                    let mut reached = current;
                    for piece_id in &piece_ids {
                        let added = OutfitCommands::add_piece(
                            &*self.wardrobe_commands,
                            actor.clone(),
                            AddPieceToOutfit {
                                id,
                                piece_id: *piece_id,
                                project_id,
                                version: reached,
                            },
                        )
                        .await;
                        match recover_version(added) {
                            // An already-contained piece is a state-based no-op
                            // at the aggregate (`Ok(vec![])`), so it also lands
                            // here; `max` keeps the reached version exact.
                            Ok(next) => reached = reached.max(next),
                            Err(error) if is_infra_outage(&error) => return Err(error),
                            // A genuine refusal is reported, never silent.
                            Err(error) => {
                                tracing::warn!(
                                    outfit = %id,
                                    error = %error,
                                    "AI apply could not add a recovered piece to the outfit"
                                );
                            }
                        }
                    }
                    version = reached;
                }
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::CreateRejected,
                        error.to_string(),
                    ));
                }
            }
            self.confirm(&mapping, version).await?;
        }

        if let Some(notes) = outfit.notes.as_deref()
            && notes_pending
        {
            let attempt = OutfitCommands::update_notes(
                &*self.wardrobe_commands,
                actor.clone(),
                UpdateOutfitNotes {
                    id,
                    notes: notes.to_owned(),
                    project_id,
                    version,
                },
            )
            .await;
            version = match recover_version(attempt) {
                Ok(version) => version,
                Err(error) if is_infra_outage(&error) => return Err(error),
                Err(error) => {
                    return Ok(ChainStep::Refused(
                        UnappliedOutfitReason::NotesRejected,
                        error.to_string(),
                    ));
                }
            };
            self.confirm(&mapping, version).await?;
        }

        Ok(ChainStep::Done(OutfitChainOutcome {
            created,
            outfit_id: id,
        }))
    }

    /// Assign one figure of the row to the row's scene (issue #546 §5.8),
    /// advancing the shared scene-stream version.
    ///
    /// Recovery, not failure: a `CharacterAlreadyAssigned` conflict means an
    /// earlier attempt — or an earlier row naming the same figure — assigned
    /// it already; the goal state holds and no event is appended. A stale
    /// expected version folds into the version the stream reached via
    /// [`recover_version`]: for a create-row the scene id came from this
    /// apply's reservation, so the conflict proves our own earlier append.
    /// For an update-row the fold may ride a concurrent manual edit; the beat
    /// dispatch below still verifies every command against the aggregate, so
    /// the fold can never invent a beat — it can only proceed at the stream's
    /// real version or be refused per costume as `BeatRejected`.
    /// Assign one figure to one scene, reporting the reached version AND whether
    /// this call appended (`false` when the figure was already there — the
    /// idempotent repeat the projector/retry path produces).
    pub(in crate::ai::workers) async fn assign_figure_to_scene(
        &self,
        actor: UserId,
        project_id: Option<ProjectId>,
        scene_id: Uuid,
        character_id: Uuid,
        version: AggregateVersion,
    ) -> Result<(AggregateVersion, bool), DomainError> {
        let attempt = self
            .scene_commands
            .assign_character(
                actor,
                AssignCharacter {
                    id: scene_id,
                    character_id,
                    project_id,
                    version,
                },
            )
            .await;
        // Appended iff the scene stream ADVANCED: `AssignCharacter` is state
        // idempotent, so an already-assigned figure returns its current version
        // without emitting an event, and counting that as a write would inflate the
        // counter on every replay (the read-back would then wait for links that are
        // never coming).
        match attempt {
            Ok(reached) => Ok((reached, reached > version)),
            Err(DomainError::Conflict { code, .. })
                if *code == SCENE_CHARACTER_ALREADY_ASSIGNED =>
            {
                Ok((version, false))
            }
            // A concurrent writer moved the stream: the reached version is
            // recoverable, but whether THIS call appended is undecidable, and a
            // counter must not guess (issue #404 doctrine: never claim a write on an
            // unknown append state).
            Err(DomainError::VersionConflict { current, .. }) if current != AggregateVersion(0) => {
                tracing::info!(
                    current = current.0,
                    "recovered AI apply scene version from a concurrent assignment"
                );
                Ok((current, false))
            }
            Err(error) => Err(error),
        }
    }

    /// Add one costume beat for a fully applied costume (issue #546 §5.8),
    /// running the mapping-row phase protocol of [`CostumePhases`] against
    /// the SCENE stream.
    ///
    /// The `scene_outfit_beat` row is addressed by the figure's mapping
    /// reference plus the outfit's per-figure position and carries the
    /// SCENE aggregate id. **Shared-stream collision:** the row's `scene`
    /// mapping row and every `scene_costume_beat` row of the same draft hold
    /// versions of the same scene stream — never read one of them alone;
    /// recover the stream version as the max across all of the row's rows
    /// (`apply_script` does) and rely on confirms being only-moves-forward.
    pub(in crate::ai::workers) async fn apply_outfit_beat(
        &self,
        dispatch: BeatDispatch<'_>,
    ) -> Result<BeatAttempt, DomainError> {
        let BeatDispatch {
            actor,
            preview_id,
            project_id,
            scene_id,
            character_id,
            beat,
            outfit_id,
            scene_version,
        } = dispatch;
        let ordinal = ordinal_of(beat.ordinal)?;
        // `BeatAddress` already carries the final mapping key, so the recovery
        // loop and this dispatch can never disagree on it.
        let lane_ref = beat.draft_ref.as_ref();
        // Non-audit idempotency read: a confirmed beat mapping means the beat
        // already applied, so the chain resumes instead of re-appending it.
        let stored = self
            .mappings
            .find(preview_id, lane_ref, beat.kind, ordinal) // ast-grep-ignore: cqrs-boundary
            .await?;
        let mapping = match stored {
            Some(row) => row,
            None => {
                self.mappings
                    .reserve(AiImportMapping::reservation(
                        preview_id,
                        lane_ref.to_owned(),
                        beat.kind.to_owned(),
                        ordinal,
                        // The beat row pins the SCENE id — the aggregate it
                        // mutates — not a derived id: the scene already exists
                        // by the time a beat is dispatched.
                        scene_id,
                    ))
                    .await?
            }
        };
        // A confirmed row means the beat already exists: re-applying the
        // preview adds no second beat (idempotency over the mapping rows).
        if !mapping.is_reserved() {
            *scene_version = (*scene_version).max(mapping.aggregate_version);
            return Ok(BeatAttempt::Settled);
        }
        let beat = |version: AggregateVersion| {
            AddOutfitBeat {
                id: scene_id,
                character_id,
                outfit_id,
                // The extracted wording lives on the outfit's notes; a beat
                // note is a crew cue the extraction does not produce.
                note: None,
                project_id,
                version,
            }
        };
        let mut version = *scene_version;
        let attempt = self
            .scene_commands
            .add_outfit_beat(actor.clone(), beat(version))
            .await;
        match attempt {
            Ok(next) => {
                *scene_version = next;
                self.confirm(&mapping, next).await?;
                return Ok(BeatAttempt::Appended);
            }
            Err(DomainError::VersionConflict { current, .. }) if current != AggregateVersion(0) => {
                // A crash between the beat append and its confirm — or a
                // concurrent writer — moved the stream. Re-dispatch ONCE at
                // the reached version below; the aggregate's guards then
                // decide (identical-last settles, append lands, refusal
                // reports), so a foreign move can never settle an absent
                // beat silently.
                tracing::info!(
                    current = current.0,
                    "recovered an AI apply scene beat from a moved scene stream"
                );
                version = current;
            }
            // The identical-last guard is the only `scene.validation`
            // refusal `AddOutfitBeat` can produce (pinned in
            // `add_costume_beat_refuses_identical_last_as_the_only_validation_error`):
            // the beat already exists as the character's last beat at
            // exactly this version — settle the row, append nothing.
            Err(DomainError::Validation { code, .. }) if *code == SCENE_VALIDATION => {
                *scene_version = (*scene_version).max(version);
                self.confirm(&mapping, version).await?;
                return Ok(BeatAttempt::Settled);
            }
            Err(error) if is_infra_outage(&error) => return Err(error),
            Err(error) => return Ok(BeatAttempt::Refused(error)),
        }
        let attempt = self
            .scene_commands
            .add_outfit_beat(actor, beat(version))
            .await;
        match attempt {
            Ok(next) => {
                *scene_version = next;
                self.confirm(&mapping, next).await?;
                Ok(BeatAttempt::Appended)
            }
            Err(DomainError::Validation { code, .. }) if *code == SCENE_VALIDATION => {
                *scene_version = (*scene_version).max(version);
                self.confirm(&mapping, version).await?;
                Ok(BeatAttempt::Settled)
            }
            Err(error) if is_infra_outage(&error) => Err(error),
            Err(error) => Ok(BeatAttempt::Refused(error)),
        }
    }
}
