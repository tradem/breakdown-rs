// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: glm-5.3-flash-flex (neuralwatt)
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: deepseek-v4-flash (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: glm-5.3-flash (neuralwatt)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use crate::ai::schedule_apply::{ScheduleApplyWorker, created_now, derive_id, recover_version};
use crate::ai::workers::apply_worker::{
    ApplyWorker, ReservedEpisodeDraft, ReservedSceneDraft, RowDayLink,
};
use breakdown_core::ai::{
    AiImportMapping, AiImportMappingRepository, AiImportQueue, PRIMARY_ORDINAL, mapping_kind,
};
use breakdown_core::character::ports::CharacterCommands;
use breakdown_core::episode::commands::CreateEpisode;
use breakdown_core::episode::ports::EpisodeCommands;
use breakdown_core::error::DomainError;
use breakdown_core::outfit::ports::OutfitCommands;
use breakdown_core::piece::ports::PieceCommands;
use breakdown_core::scene::commands::CreateScene;
use breakdown_core::scene::events::SceneSource;
use breakdown_core::scene::ports::SceneCommands;
use breakdown_core::scene_shoot::commands::PlanSceneShoot;
use breakdown_core::scene_shoot::ports::SceneShootCommands;
use breakdown_core::season::ports::SeasonRepository;
use breakdown_core::shared::{AggregateVersion, EpisodeId, SceneShootId, UserId};
use breakdown_core::shooting_day::ports::ShootingDayCommands;
use std::sync::Arc;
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
    /// Advance a mapping row to the version the aggregate just reached. The
    /// repository only moves forward, so a late duplicate can never roll a
    /// confirmed phase back onto a reservation.
    pub(in crate::ai::workers) async fn confirm(
        &self,
        mapping: &AiImportMapping,
        version: AggregateVersion,
    ) -> Result<(), DomainError> {
        self.mappings
            .insert(AiImportMapping {
                preview_id: mapping.preview_id,
                draft_ref: mapping.draft_ref.clone(),
                aggregate_kind: mapping.aggregate_kind.clone(),
                ordinal: mapping.ordinal,
                aggregate_id: mapping.aggregate_id,
                aggregate_version: version,
            })
            .await
    }

    /// Reserve the aggregate id for `(preview_id, episode_ref, 'episode', 0)`
    /// and create the episode one draft episode group maps to (issue #581,
    /// mirroring [`Self::create_scene_reserved`]).
    ///
    /// The mapping row is keyed by the GROUP ref, not a draft row ref, so
    /// every row of the group converges on ONE episode. A reservation means a
    /// previous attempt already claimed the aggregate id: the reservation
    /// wins, the create is re-driven through `created_now` (our own earlier
    /// append), and the confirm finishes the interrupted attempt. Returns the
    /// episode id and whether THIS call appended the `EpisodeCreated` (not
    /// counted again on a retry).
    pub(in crate::ai::workers) async fn create_episode_reserved(
        &self,
        actor: UserId,
        draft: ReservedEpisodeDraft,
    ) -> Result<(EpisodeId, bool), DomainError> {
        let ReservedEpisodeDraft {
            preview_id,
            episode_ref,
            block_id,
            project_id,
            number,
            name,
        } = draft;
        let stored = self
            .mappings
            .find(
                preview_id,
                &episode_ref,
                mapping_kind::EPISODE,
                PRIMARY_ORDINAL,
            )
            .await?;
        let candidate_id = match stored {
            Some(mapping) => mapping.aggregate_id,
            None => {
                // Derived, never generated fresh: the id must be re-derivable
                // after a crash so a retry converges on the same stream
                // (issue #182, mirroring the scene reservation).
                derive_id(
                    preview_id,
                    &episode_ref,
                    mapping_kind::EPISODE,
                    PRIMARY_ORDINAL,
                )
            }
        };
        let reservation = self
            .mappings
            .reserve(AiImportMapping::reservation(
                preview_id,
                episode_ref,
                mapping_kind::EPISODE.to_owned(),
                PRIMARY_ORDINAL,
                candidate_id,
            ))
            .await?;
        let id = reservation.aggregate_id;
        let outcome = created_now(
            self.episode_commands
                .create(
                    actor,
                    CreateEpisode {
                        id,
                        block_id,
                        project_id,
                        number,
                        name,
                    },
                )
                .await,
        )?;
        self.mappings
            .insert(AiImportMapping {
                preview_id: reservation.preview_id,
                draft_ref: reservation.draft_ref,
                aggregate_kind: reservation.aggregate_kind,
                ordinal: reservation.ordinal,
                aggregate_id: id,
                aggregate_version: outcome.version,
            })
            .await?;
        Ok((EpisodeId::from_uuid(id), outcome.appended))
    }

    /// Reserve `candidate_id` for `(preview_id, draft_ref, 'scene', 0)` *before*
    /// dispatching `CreateScene`, then confirm the mapping — mirroring the
    /// schedule apply path (issue #338).
    ///
    /// The reservation is insert-if-absent: concurrent duplicates (or a retry
    /// after a crashed confirm) converge on the winning row's id, and the
    /// command runs against that id. A `VersionConflict` on the reserved
    /// stream proves our own earlier append, so `recover_version` treats it
    /// as success instead of duplicating the scene.
    /// Create the scene under its reserved id, reporting whether THIS call
    /// appended the `SceneCreated` event.
    ///
    /// `false` means the reserved stream already held our append — a crash
    /// retry, or a concurrent duplicate that won the `ExpectedVersion::Empty`
    /// race and was recovered through `created_now` (issue #763 review). The
    /// applied-episode summary must not count such a row again: the scene sits
    /// where the winning attempt put it, which is not necessarily this request's
    /// episode target.
    pub(in crate::ai::workers) async fn create_scene_reserved(
        &self,
        actor: UserId,
        draft: ReservedSceneDraft,
    ) -> Result<(Uuid, AggregateVersion, bool), DomainError> {
        let ReservedSceneDraft {
            preview_id,
            draft_ref,
            candidate_id,
            episode_id,
            project_id,
            details,
        } = draft;
        let reservation = self
            .mappings
            .reserve(AiImportMapping::reservation(
                preview_id,
                draft_ref,
                mapping_kind::SCENE.to_owned(),
                PRIMARY_ORDINAL,
                candidate_id,
            ))
            .await?;
        let id = reservation.aggregate_id;
        let outcome = created_now(
            self.scene_commands
                .create(
                    actor,
                    CreateScene {
                        id,
                        episode_id,
                        project_id,
                        details,
                        // AI-provenance for the script import (issue #517):
                        // the document id is the import job id, the draft_ref
                        // the external_ref. Confidence is `None` — the preview
                        // pipeline carries no model confidence, so we record no
                        // invented value.
                        source: SceneSource::AiExtracted {
                            document_id: preview_id.as_uuid(),
                            external_ref: Some(reservation.draft_ref.clone()),
                            confidence: None,
                        },
                    },
                )
                .await,
        )?;
        let version = outcome.version;
        self.mappings
            .insert(AiImportMapping {
                preview_id: reservation.preview_id,
                draft_ref: reservation.draft_ref,
                aggregate_kind: reservation.aggregate_kind,
                ordinal: reservation.ordinal,
                aggregate_id: id,
                aggregate_version: version,
            })
            .await?;
        Ok((id, version, outcome.appended))
    }

    /// The schedule-apply machinery driving one row's day resolution and
    /// scene link (issue #706) — the same reservation protocol the schedule
    /// path runs, built from this worker's own ports.
    pub(in crate::ai::workers) fn day_linker(&self) -> ScheduleApplyWorker<C, SD, SS, M> {
        ScheduleApplyWorker {
            scene_commands: Arc::clone(&self.scene_commands),
            shooting_day_commands: Arc::clone(&self.shooting_day_commands),
            scene_shoot_commands: Arc::clone(&self.scene_shoot_commands),
            mappings: Arc::clone(&self.mappings),
        }
    }

    /// Link one applied scene row to its accepted day group's shooting day
    /// (issue #706): dispatch `ScheduleSceneOnShootingDay` with the same
    /// recover-once pattern the costume beats run, then plan the `scene_shoot`
    /// pair through the schedule path's reservation protocol (reserve →
    /// command → confirm). Returns whether this call planned a pair.
    ///
    /// Only a *confirmed* pair mapping ends the work (mirrors the schedule
    /// path): a reservation means a previous attempt died between the command
    /// and the confirm, so the row must be re-driven onto the reserved id.
    pub(in crate::ai::workers) async fn schedule_row_on_day(
        &self,
        actor: UserId,
        link: RowDayLink<'_>,
    ) -> Result<bool, DomainError> {
        let RowDayLink {
            preview_id,
            project_id,
            scene_id,
            day,
            scene_version,
            planned_order,
        } = link;
        let day_linker = self.day_linker();
        let pair_key = format!("scene-shoot:{}:{}", scene_id, day.0);
        // `planned_order` arrives pre-allocated in PLAN order (issue #706): the
        // allocation must be independent of dispatch order and reproducible on a
        // retry, so it can no longer be derived from a counter advanced here.
        // It is consumed by the confirmed-pair early return below exactly like
        // before — every planned row owns one order on every attempt.
        // Read the idempotency projection (non-audit): the spec requires the
        // mapping lookup so a retried apply re-drives an unfinished pair
        // instead of planning a second scene shoot. Not audit-context
        // resolution — project_id comes from the request. (Suppression
        // directive on the find line below.)
        if self
            .mappings
            .find(
                preview_id,
                &pair_key,
                mapping_kind::SCENE_SHOOT,
                PRIMARY_ORDINAL,
            ) // ast-grep-ignore: cqrs-boundary
            .await?
            .is_some_and(|mapping| !mapping.is_reserved())
        {
            return Ok(false);
        }

        // Step 1 (reserve): make the SceneShootId durable before the command
        // so a crash between append and confirm retries onto the same
        // aggregate. The id is derived deterministically from (preview_id,
        // pair_key) so a retry re-derives the SAME id (issue #182).
        let scene_shoot_id = SceneShootId::from_uuid(derive_id(
            preview_id,
            &pair_key,
            mapping_kind::SCENE_SHOOT,
            PRIMARY_ORDINAL,
        ));
        let reservation = self
            .mappings
            .reserve(AiImportMapping::reservation(
                preview_id,
                pair_key,
                mapping_kind::SCENE_SHOOT.to_owned(),
                PRIMARY_ORDINAL,
                scene_shoot_id.0,
            ))
            .await?;
        let scene_shoot_id = SceneShootId::from_uuid(reservation.aggregate_id);

        // Step 2a (scene link): state-idempotent; a stale version — a crash
        // between the link append and the pair confirm — recovers once at the
        // reached version (same pattern as the costume beats above).
        let mut version = *scene_version;
        version = match day_linker
            .schedule_scene(actor.clone(), scene_id, day, project_id, version)
            .await
        {
            Ok(next) => next,
            Err(DomainError::VersionConflict { current, .. }) if current != AggregateVersion(0) => {
                tracing::info!(
                    current = current.0,
                    "recovered an AI apply scene-day link from a moved scene stream"
                );
                current
            }
            Err(error) => return Err(error),
        };
        *scene_version = (*scene_version).max(version);

        // Step 2b (scene_shoot pair): dispatch onto the reserved stream — a
        // retry re-drives it, the adapter's ExpectedVersion::Empty then
        // reports the current version (recovery). The planned order was
        // allocated above, before the confirmed-pair early return.

        // Step 2c (command): a retry re-dispatches onto the reserved stream,
        // which already carries the SceneShootPlanned event — the adapter's
        // ExpectedVersion::Empty then reports the current version (recovery).
        let version = recover_version(
            self.scene_shoot_commands
                .plan(
                    actor,
                    PlanSceneShoot {
                        id: scene_shoot_id,
                        scene_id,
                        shooting_day_id: day,
                        project_id,
                        planned_order,
                    },
                )
                .await
                .map(|(_, version)| version),
        )?;

        // Step 3 (confirm).
        self.mappings
            .insert(AiImportMapping {
                preview_id: reservation.preview_id,
                draft_ref: reservation.draft_ref,
                aggregate_kind: reservation.aggregate_kind,
                ordinal: reservation.ordinal,
                aggregate_id: scene_shoot_id.0,
                aggregate_version: version,
            })
            .await?;
        Ok(true)
    }
}
