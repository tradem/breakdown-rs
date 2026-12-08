// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: gpt-5.6-luna (opencode-go)
// Co-authored-by: longcat-2.0-free (opencode)
// Co-authored-by: qwen3.8-flash (opencode-go)
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

use breakdown_core::ai::{
    AiImportJobId, AiImportMapping, AiImportMappingRepository, MergedPreview, PRIMARY_ORDINAL,
    ensure_merge_applyable, mapping_kind,
};
use breakdown_core::error::DomainError;
use breakdown_core::scene::commands::ScheduleSceneOnShootingDay;
use breakdown_core::scene::ports::SceneCommands;
use breakdown_core::scene_shoot::commands::PlanSceneShoot;
use breakdown_core::scene_shoot::ports::SceneShootCommands;
use breakdown_core::shared::{
    AggregateVersion, EpisodeId, LexicalSortKey, ProjectId, SceneShootId, ShootingDayId, UserId,
};
use breakdown_core::shooting_day::commands::CreateShootingDay;
use breakdown_core::shooting_day::events::ShootingDaySource;
use breakdown_core::shooting_day::ports::ShootingDayCommands;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Reviewed schedule-side apply request. `project_id` is supplied by the API
/// edge and is never looked up by this write-side worker.
pub struct ScheduleApplyRequest<'a> {
    pub actor: UserId,
    pub preview_id: AiImportJobId,
    pub preview: &'a MergedPreview,
    pub project_id: Option<ProjectId>,
}

pub struct ScheduleApplyWorker<SC, SD, SS, M> {
    pub scene_commands: Arc<SC>,
    pub shooting_day_commands: Arc<SD>,
    pub scene_shoot_commands: Arc<SS>,
    pub mappings: Arc<M>,
}

impl<SC, SD, SS, M> ScheduleApplyWorker<SC, SD, SS, M>
where
    SC: SceneCommands + 'static,
    SD: ShootingDayCommands + 'static,
    SS: SceneShootCommands + 'static,
    M: AiImportMappingRepository + 'static,
{
    pub async fn apply(
        &self,
        request: ScheduleApplyRequest<'_>,
    ) -> Result<ScheduleApplyResult, DomainError> {
        ensure_merge_applyable(request.preview)
            .map_err(|error| DomainError::conflict(error.to_string()))?;

        // Prime the per-run mapping cache once so every day and `(scene, day)`
        // `find` below is answered in memory instead of issuing N+1 SQL reads.
        // Non-audit idempotency read (`project_id` comes from the API edge).
        self.mappings
            .list_by_preview(request.preview_id) // ast-grep-ignore: cqrs-boundary
            .await?;

        let mut day_by_key: HashMap<String, AppliedDay> = HashMap::new();
        let mut scene_versions: HashMap<Uuid, AggregateVersion> = request
            .preview
            .scenes
            .iter()
            .map(|merged| (merged.scene.id, merged.scene.version))
            .collect();
        let mut created_days = 0u32;
        let mut planned_scene_shoots = 0u32;

        // Fallback order keys must live above every supplied order, otherwise a
        // missing `row.order` can collide with (or reorder before) an explicit
        // one.
        let max_supplied_order = request
            .preview
            .scenes
            .iter()
            .flat_map(|merged| merged.schedule_rows.iter())
            .filter_map(|row| row.order)
            .max()
            .unwrap_or(0);
        // Monotonic counter for fallback orders: `scene_index + row_index` is
        // not unique across the nested loops (scene 0 row 1 == scene 1 row 0).
        let mut fallback_order: u32 = max_supplied_order;

        for merged in &request.preview.scenes {
            for row in &merged.schedule_rows {
                let day_key = format!(
                    "shooting-day:{}:{}:{}",
                    merged.scene.episode_id.0,
                    row.date.map_or_default(|date| date.to_string()),
                    row.shooting_day_label.as_deref().unwrap_or_default()
                );
                let day = if let Some(day) = day_by_key.get(&day_key) {
                    *day
                } else {
                    let day = self
                        .resolve_day(
                            request.actor.clone(),
                            DayDraft {
                                preview_id: request.preview_id,
                                draft_ref: day_key.clone(),
                                episode_id: merged.scene.episode_id,
                                label: row.shooting_day_label.clone(),
                                date: row.date,
                                project_id: request.project_id,
                                // Issue #722: the day group's hybrid score,
                                // aggregated from the group's schedule rows
                                // (first non-None wins; the worker scores a
                                // whole day group with one value).
                                confidence: merged
                                    .schedule_rows
                                    .iter()
                                    .filter(|group_row| {
                                        group_row.shooting_day_label == row.shooting_day_label
                                    })
                                    .find_map(|group_row| group_row.shooting_day_score),
                            },
                        )
                        .await?;
                    // The schedule apply's counter keeps its meaning: it counts the
                    // day groups this run DROVE into a day, whether by appending it
                    // or by recovering the append of a crashed attempt (its run-level
                    // `day_by_key` cache resolves each group exactly once, so no row
                    // can double-count — issue #1061).
                    if day.creation.drove_the_day() {
                        created_days += 1;
                    }
                    day_by_key.insert(day_key.clone(), day);
                    day
                };

                let pair_key = format!("scene-shoot:{}:{}", merged.scene.id, day.id.0);
                // Read the idempotency projection (non-audit): the spec requires
                // the mapping lookup so a retried apply dispatches Update…
                // instead of duplicating a scene shoot. Not audit-context
                // resolution — project_id comes from the API edge request.
                // (Suppression directive on the find line below.)
                //
                // Only a *confirmed* mapping ends the work for this row. A
                // reservation means a previous attempt died between the command
                // and the mapping write, so the row must be re-driven — onto the
                // reserved id, which is what keeps the retry from planning a
                // second scene shoot (issue #179).
                if self
                    .mappings
                    .find(
                        request.preview_id,
                        &pair_key,
                        mapping_kind::SCENE_SHOOT,
                        PRIMARY_ORDINAL,
                    ) // ast-grep-ignore: cqrs-boundary
                    .await?
                    .is_some_and(|mapping| !mapping.is_reserved())
                {
                    continue;
                }

                // Compute the order BEFORE any command dispatch: the fallback
                // can fail (u32::MAX supplied order leaves no unique fallback
                // value) and must not leave the scene already scheduled.
                let order = if let Some(order) = row.order {
                    order
                } else {
                    // checked_add: a supplied order of u32::MAX leaves no
                    // unique fallback value above it — fail loudly instead
                    // of saturating onto a duplicate order key.
                    fallback_order = fallback_order.checked_add(1).ok_or_else(|| {
                        DomainError::validation("cannot allocate a unique fallback planned order")
                    })?;
                    fallback_order
                };
                let planned_order = LexicalSortKey::new(format!("{order:08}"))
                    .map_err(|error| DomainError::validation(error.to_string()))?;

                // Step 1 (reserve): make the SceneShootId durable *before* the
                // command so a crash between append and confirm retries onto the
                // same aggregate. `reserve` returns the winning row, so a
                // reservation from an earlier attempt wins over the fresh id.
                //
                // The id is derived deterministically from (preview_id, pair_key)
                // so a retry after a mapping-write failure re-derives the SAME
                // id — letting the aggregate reject the duplicate (issue #182).
                let scene_shoot_id = SceneShootId::from_uuid(derive_id(
                    request.preview_id,
                    &pair_key,
                    mapping_kind::SCENE_SHOOT,
                    PRIMARY_ORDINAL,
                ));
                let reservation = self
                    .mappings
                    .reserve(AiImportMapping::reservation(
                        request.preview_id,
                        pair_key,
                        mapping_kind::SCENE_SHOOT.to_owned(),
                        PRIMARY_ORDINAL,
                        scene_shoot_id.0,
                    ))
                    .await?;
                // Schedule apply has no `claim_apply_run` lock: if a concurrent
                // apply confirmed this pair after our initial `list_by_preview`,
                // `reserve` returns that confirmed row — skip before dispatching
                // `schedule_scene` at a now-stale scene version.
                if !reservation.is_reserved() {
                    continue;
                }
                let scene_shoot_id = SceneShootId::from_uuid(reservation.aggregate_id);

                let scene_version =
                    scene_versions
                        .get(&merged.scene.id)
                        .copied()
                        .ok_or_else(|| {
                            DomainError::validation(format!(
                                "missing scene version for {}",
                                merged.scene.id
                            ))
                        })?;
                let scene_version = self
                    .schedule_scene(
                        request.actor.clone(),
                        merged.scene.id,
                        day.id,
                        request.project_id,
                        scene_version,
                    )
                    .await?;
                scene_versions.insert(merged.scene.id, scene_version);

                // Step 2 (command): a retry re-dispatches onto the reserved
                // stream, which already carries the SceneShootPlanned event.
                // The adapter's ExpectedVersion::Empty then reports the current
                // version instead of appending — that is the recovery path.
                let version = recover_version(
                    self.scene_shoot_commands
                        .plan(
                            request.actor.clone(),
                            PlanSceneShoot {
                                id: scene_shoot_id,
                                scene_id: merged.scene.id,
                                shooting_day_id: day.id,
                                project_id: request.project_id,
                                planned_order,
                            },
                        )
                        .await
                        .map(|(_, version)| version),
                )?;

                // Step 3 (confirm): advance the reservation to the real version.
                self.mappings
                    .insert(AiImportMapping {
                        preview_id: reservation.preview_id,
                        draft_ref: reservation.draft_ref,
                        aggregate_kind: reservation.aggregate_kind,
                        // The winning row's own key parts: `reserve` is
                        // insert-if-absent on the full key, so these echo what was
                        // asked for and can never drift from it.
                        ordinal: reservation.ordinal,
                        aggregate_id: scene_shoot_id.0,
                        aggregate_version: version,
                    })
                    .await?;
                planned_scene_shoots += 1;
            }
        }

        Ok(ScheduleApplyResult {
            created_days,
            planned_scene_shoots,
        })
    }

    /// Dispatch `ScheduleSceneOnShootingDay`, tolerating an already-linked day.
    /// Shared with the script apply path (issue #706).
    ///
    /// On a retry the scene may already link the day from the crashed attempt.
    /// The Scene aggregate reports that state-idempotent case as
    /// `ExecuteResult::Idempotent`, which the adapter maps to the current
    /// version — so this only has to forward the result. A genuinely stale
    /// version still surfaces as `VersionConflict`, which is *not* swallowed
    /// here: the caller's per-row version bookkeeping must fail loudly.
    pub(crate) async fn schedule_scene(
        &self,
        actor: UserId,
        scene_id: Uuid,
        shooting_day_id: ShootingDayId,
        project_id: Option<ProjectId>,
        version: AggregateVersion,
    ) -> Result<AggregateVersion, DomainError> {
        self.scene_commands
            .schedule_on_shooting_day(
                actor,
                ScheduleSceneOnShootingDay {
                    id: scene_id,
                    shooting_day_id,
                    project_id,
                    version,
                },
            )
            .await
    }

    /// Resolve one draft row to its shooting day, creating the aggregate on
    /// first sight (issue #179 reservation protocol). Shared with the script
    /// apply path (issue #706), which drives the same machinery per accepted
    /// day group.
    ///
    /// [`AppliedDay::creation`] distinguishes the call that appended the day from
    /// one that only recovered it, so each caller can count what its own report
    /// means (issue #1061).
    pub(crate) async fn resolve_day(
        &self,
        actor: UserId,
        draft: DayDraft,
    ) -> Result<AppliedDay, DomainError> {
        // Read the idempotency projection (non-audit): a retried apply must
        // reuse the previously created shooting day instead of creating a
        // duplicate. project_id comes from the API edge request, not this read.
        // (Suppression directive on the find line below.)
        //
        // A *reserved* mapping is not a finished day: the previous attempt
        // crashed before confirming, so fall through and re-drive the command
        // onto the reserved id (issue #179).
        if let Some(mapping) = self
            .mappings
            .find(
                draft.preview_id,
                &draft.draft_ref,
                mapping_kind::SHOOTING_DAY,
                PRIMARY_ORDINAL,
            ) // ast-grep-ignore: cqrs-boundary
            .await?
            .filter(|mapping| !mapping.is_reserved())
        {
            return Ok(AppliedDay {
                id: ShootingDayId::from_uuid(mapping.aggregate_id),
                version: mapping.aggregate_version,
                creation: DayCreation::Existing,
            });
        }
        // Derive a STABLE id from (preview_id, draft_ref) *before* the
        // reservation so a retry after a mapping-write failure re-derives the
        // SAME id — letting the aggregate itself reject the duplicate (issue
        // #182). See derive_id for why this is the one UUIDv7-rule exception.
        let id = ShootingDayId::from_uuid(derive_id(
            draft.preview_id,
            &draft.draft_ref,
            mapping_kind::SHOOTING_DAY,
            PRIMARY_ORDINAL,
        ));
        let order_key = LexicalSortKey::new(format!("day-{id}"))
            .map_err(|error| DomainError::validation(error.to_string()))?;

        // Step 1 (reserve): persist the ShootingDayId before the command, so a
        // crash before the confirm retries onto the same aggregate.
        let reservation = self
            .mappings
            .reserve(AiImportMapping::reservation(
                draft.preview_id,
                draft.draft_ref.clone(),
                mapping_kind::SHOOTING_DAY.to_owned(),
                PRIMARY_ORDINAL,
                id.0,
            ))
            .await?;
        // Same no-lock race as the pair reservation below, on the day side: a
        // concurrent apply may have confirmed this day after our prime, and
        // `reserve` then hands back that confirmed row instead of a fresh one.
        if !reservation.is_reserved() {
            return Ok(AppliedDay {
                id: ShootingDayId::from_uuid(reservation.aggregate_id),
                version: reservation.aggregate_version,
                creation: DayCreation::Existing,
            });
        }
        let id = ShootingDayId::from_uuid(reservation.aggregate_id);

        // Step 2 (command): on a retry the stream already exists, so the
        // ExpectedVersion::Empty adapter reports the current version instead of
        // appending a duplicate ShootingDayCreated. `created_now` keeps the
        // *appended* half of that answer: only the call that actually appended
        // created the aggregate, so only that call may report `created` — a
        // sibling row of the same day group that merely re-drove the command
        // counts as a recovery, not as a second creation (issue #1061).
        let outcome = created_now(
            self.shooting_day_commands
                .create(
                    actor,
                    CreateShootingDay {
                        id,
                        episode_id: draft.episode_id,
                        project_id: draft.project_id,
                        label: draft.label,
                        order_key,
                        date: draft.date,
                        source: ShootingDaySource::AiExtracted {
                            document_id: draft.preview_id.as_uuid(),
                            external_ref: Some(draft.draft_ref),
                            // Honest provenance (issue #517): `None` when no
                            // decision model produced a score (issue #722
                            // wires the hybrid day score in; the None
                            // fallback is unchanged).
                            confidence: draft.confidence,
                        },
                    },
                )
                .await,
        )?;
        let version = outcome.version;

        // Step 3 (confirm).
        self.mappings
            .insert(AiImportMapping {
                preview_id: reservation.preview_id,
                draft_ref: reservation.draft_ref,
                aggregate_kind: reservation.aggregate_kind,
                ordinal: reservation.ordinal,
                aggregate_id: id.0,
                aggregate_version: version,
            })
            .await?;
        Ok(AppliedDay {
            id,
            version,
            // The append, not "we took the create branch": only the call that won
            // the `ExpectedVersion::Empty` race created the day (issue #1061).
            creation: if outcome.appended {
                DayCreation::Appended
            } else {
                DayCreation::Recovered
            },
        })
    }
}

/// Derive a deterministic, UUIDv7-shaped aggregate id from the **full** mapping
/// row key `(preview_id, draft_ref, aggregate_kind, ordinal)`.
///
/// The kind and the ordinal must be hashed in and not just the `draft_ref`: one
/// reviewed draft row produces a scene, its figures and its costumes, all of
/// which share that reference. Deriving from the reference alone would hand the
/// scene and its first costume the *same* aggregate id (design D4).
///
/// Apply ids MUST be stable across retries: a retry after a
/// mapping-write failure must re-derive the *same* id so the aggregate's
/// `ExpectedVersion::Empty` guard rejects the duplicate (reporting
/// `VersionConflict { current }`, which `recover_version` treats as success).
/// A random id would reopen the crash window that the mapping projection
/// alone cannot close (issue #182). Shared with the script apply path, whose
/// concurrent-duplicate window is closed the same way (issue #338).
///
/// This is the one exception to the repository UUIDv7 rule (AGENTS.md §3):
/// a time-based UUIDv7 cannot be derived from static inputs, so we hash
/// `(preview_id, draft_ref)` with SHA-256, truncate to 128 bits, and tag the
/// result with the version-7 / variant-10 bits — keeping it shape-
/// compatible with every other id in the system. Collision probability is
/// bounded by the birthday paradox at 2^-64, negligible for the cardinality
/// of schedule-apply operations.
pub(crate) fn derive_id(
    preview_id: AiImportJobId,
    draft_ref: &str,
    aggregate_kind: &str,
    ordinal: i32,
) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(preview_id.as_uuid().as_bytes());
    hasher.update(draft_ref.as_bytes());
    // Length-prefix each part so `(ref="a", kind="bc")` cannot produce the same
    // digest as `(ref="abc", kind="")`.
    hasher.update((aggregate_kind.len() as u32).to_le_bytes());
    hasher.update(aggregate_kind.as_bytes());
    hasher.update(ordinal.to_le_bytes());
    let hash = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    // Set version 7 (0111) at byte 6 and variant 10 at byte 8.
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// Recover the aggregate version of a create-style command that a previous,
/// crashed attempt already appended.
///
/// `CreateScene`, `CreateShootingDay` and `PlanSceneShoot` all dispatch with
/// `ExpectedVersion::Empty`. Re-driving them onto a stream that a prior attempt
/// wrote yields `VersionConflict { current }`, whose `current` is precisely the
/// version the idempotency mapping needs. Because the id came from a durable
/// reservation, that conflict proves *our own* earlier append — not a foreign
/// writer — so treating it as success is safe and is what closes the crash
/// window (issue #179). Shared with the script apply path (issue #338).
///
/// `current == 0` means the stream is genuinely empty, i.e. the conflict did
/// not come from a prior append; that is propagated as an error rather than
/// confirming a mapping to a nonexistent aggregate.
///
/// A create path that has to REPORT whether it created the aggregate uses
/// [`created_now`] instead: the version alone cannot tell an append from a
/// recovery (issue #1061).
pub(crate) fn recover_version(
    result: Result<AggregateVersion, DomainError>,
) -> Result<AggregateVersion, DomainError> {
    match result {
        Ok(version) => Ok(version),
        Err(DomainError::VersionConflict { current, .. }) if current != AggregateVersion(0) => {
            tracing::info!(
                current = current.0,
                "recovered AI schedule-apply aggregate version from a reserved stream"
            );
            Ok(current)
        }
        Err(error) => Err(error),
    }
}

/// Outcome of a create-style dispatch against a reserved aggregate id.
pub(crate) struct CreateOutcome {
    pub(crate) version: AggregateVersion,
    /// `false` when the stream already carried the event — a retry landing on its
    /// own reservation (issue #179), or a concurrent sibling row that reached the
    /// stream second — which must not be counted as a second creation in the
    /// apply report (issue #1061).
    pub(crate) appended: bool,
}

/// [`recover_version`] plus whether the append happened now.
///
/// Same reasoning: the id came from *this* apply's reservation, so a version
/// conflict on that stream proves our own earlier append and not a foreign
/// writer. The `appended` half is what the wire counters need — a recovered
/// dispatch drove the aggregate but did not create it, so counting it inflates
/// `created_days` (issue #1061).
///
/// Exactly one dispatch per stream can append: the `ExpectedVersion::Empty`
/// precondition is checked before the command handler runs, so every competing
/// row gets `VersionConflict`, never a silent success. The sum of `appended`
/// over the rows of one day group is therefore exactly one, however the rows are
/// scheduled — which is why the count is reproducible.
pub(crate) fn created_now<Id>(
    result: Result<(Id, AggregateVersion), DomainError>,
) -> Result<CreateOutcome, DomainError> {
    match result {
        Ok((_, version)) => Ok(CreateOutcome {
            version,
            appended: true,
        }),
        Err(DomainError::VersionConflict { current, .. }) if current != AggregateVersion(0) => {
            tracing::info!(
                current = current.0,
                "recovered an AI apply aggregate from its own reserved stream"
            );
            Ok(CreateOutcome {
                version: current,
                appended: false,
            })
        }
        Err(error) => Err(error),
    }
}

pub(crate) struct DayDraft {
    pub preview_id: AiImportJobId,
    pub draft_ref: String,
    pub episode_id: EpisodeId,
    pub label: Option<String>,
    pub date: Option<jiff::civil::Date>,
    pub project_id: Option<ProjectId>,
    /// Hybrid day score (issue #722) →
    /// `ShootingDaySource::AiExtracted.confidence`. `None` stays honest
    /// `None` (no decision model configured, or the scoring pass failed).
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppliedDay {
    pub id: ShootingDayId,
    pub version: AggregateVersion,
    /// What this call did to the day's stream — see [`DayCreation`].
    pub creation: DayCreation,
}

/// What one [`ScheduleApplyWorker::resolve_day`] call did to a shooting day's
/// stream (issue #1061).
///
/// A single `bool` cannot serve both apply paths, because they resolve a day
/// group differently: the schedule apply keeps ONE `day_by_key` cache per run, so
/// its `created_days` answers "how many day groups did this run resolve into a
/// day" — a retry that recovers the day a crashed attempt already appended still
/// reports it, and no row can count it twice. The script apply deliberately keeps
/// the cache row-local and runs rows concurrently, so the same group is resolved
/// once per row; its counter must count APPENDS only, or it reports one created
/// day per racing row (the defect behind this issue).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayCreation {
    /// This call appended `ShootingDayCreated`.
    Appended,
    /// The stream already carried the event — a crashed attempt's append, or a
    /// racing sibling row's. This call only recovered the current version.
    Recovered,
    /// A confirmed mapping answered the lookup, so no command was dispatched.
    Existing,
}

impl DayCreation {
    /// `true` only for the call that actually appended the day: the script apply
    /// counts this, so one day group is one created day however the rows race.
    #[must_use]
    pub fn appended(self) -> bool {
        matches!(self, Self::Appended)
    }

    /// `true` when this call drove the day into existence, by appending it or by
    /// recovering a prior append: the schedule apply counts this (unchanged by
    /// the issue #1061 fix).
    #[must_use]
    pub fn drove_the_day(self) -> bool {
        !matches!(self, Self::Existing)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleApplyResult {
    pub created_days: u32,
    pub planned_scene_shoots: u32,
}
