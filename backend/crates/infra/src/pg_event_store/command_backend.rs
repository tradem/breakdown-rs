// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Unified command execution over the two event-store backends (ADR-044
//! Wave 4.2, issue #1147).
//!
//! The command adapters in [`crate::event_store::command_adapters`] were
//! written against the `kameo_es` `CommandService`. This module adds a
//! backend switch with the same call-site ergonomics:
//!
//! ```ignore
//! let result = KameoEntityBridge::<SceneAggregate>::execute(
//!     &self.commands,
//!     id,
//!     KameoCommandBridge(cmd),
//! )
//! .expected_version(ExpectedVersion::Exact(stream_version))
//! .metadata(metadata)
//! .await;
//! ```
//!
//! [`BackendExecuteExt`] provides the `execute` entry point for a
//! [`CommandBackend`]. The returned [`BackendExecute`] builder mirrors the
//! `kameo_es` builder surface (`expected_version`, `metadata`) and additionally
//! accepts the PostgreSQL transaction guards (`uniqueness_claim`,
//! `day_wrap_guard`, `shooting_day_wrap`). On the SierraDB backend those
//! guards are ignored because the adapters already take the legacy
//! lock/reservation before the append (the legacy path stays intact during the
//! soak window).
//!
//! The PostgreSQL backend runs the whole command in one place: it reads the
//! stream, replays the aggregate through [`kameo_es::Apply`], checks
//! `is_idempotent`, calls `handle`, serializes the emitted events as the
//! canonical JSON wire form (ADR-044 §1) and appends them — optionally behind
//! the atomic uniqueness claim or shooting-day wrap guard of
//! [`PgAggregateExecutor`].

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::future::IntoFuture;
use std::time::Instant;

use breakdown_core::error::DomainError;
use breakdown_core::es::{EventStore as _, ExpectedVersion as CoreExpectedVersion};
use breakdown_core::shared::{AggregateVersion, EventMetadata, ShootingDayId};
use futures::FutureExt;
use futures::future::BoxFuture;
use jiff::Timestamp;
use kameo_es::command_service::{CommandService, ExecuteResult};
use kameo_es::error::ExecuteError;
use kameo_es::{Apply, Command, CommandName, Context, Entity, EventType, Metadata};
use sierradb_client::{CurrentVersion, ExpectedVersion};
use sqlx::PgPool;

use crate::pg_event_store::{PgAggregateExecutor, PgEventStore, UniquenessClaim, stream_id_for};

/// Error surface of a backend command execution.
///
/// Wraps the [`DomainError`] the API maps to an HTTP problem and keeps the
/// SierraDB compensation signal (`rejected_before_append`) that the ADR-036
/// reservation path needs: only a command rejected by the aggregate *before*
/// any append may release its claim inline.
#[derive(Debug)]
pub struct CommandError {
    /// The error to propagate to the caller.
    pub domain: DomainError,
    /// True only when the aggregate rejected the command before any append
    /// (the old `ExecuteError::Handle` case).
    pub rejected_before_append: bool,
}

impl CommandError {
    /// Build a PostgreSQL-side failure (never eligible for claim release).
    #[must_use]
    pub fn from_domain(domain: DomainError) -> Self {
        Self {
            domain,
            rejected_before_append: false,
        }
    }

    /// Convert a SierraDB execution error.
    #[must_use]
    pub fn from_sierra<E>(error: ExecuteError<E>) -> Self
    where
        E: Into<DomainError> + fmt::Debug,
    {
        match error {
            ExecuteError::Handle(handle) => Self {
                domain: handle.into(),
                rejected_before_append: true,
            },
            ExecuteError::IncorrectExpectedVersion {
                current, expected, ..
            } => Self {
                domain: DomainError::VersionConflict {
                    expected: expected_domain_version(expected),
                    current: current_domain_version(current),
                },
                rejected_before_append: false,
            },
            other => Self {
                domain: DomainError::conflict(format!("{other:?}")),
                rejected_before_append: false,
            },
        }
    }

    /// Consume the wrapper and return the domain error.
    #[must_use]
    pub fn into_domain(self) -> DomainError {
        self.domain
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.domain, f)
    }
}

impl std::error::Error for CommandError {}

impl From<DomainError> for CommandError {
    fn from(domain: DomainError) -> Self {
        Self::from_domain(domain)
    }
}

/// Backend-independent result of one command execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutcome {
    /// The command produced events (or an empty batch for a state-based
    /// no-op). `version` is the last appended domain version, `None` when the
    /// aggregate emitted no events.
    Executed {
        /// Number of events emitted by the command.
        event_count: usize,
        /// Domain version after the append (`None` for a zero-event no-op).
        version: Option<AggregateVersion>,
    },
    /// The command was an idempotent no-op at `version`.
    Idempotent {
        /// Current domain version of the aggregate.
        version: AggregateVersion,
    },
}

/// Convert the SierraDB builder's `ExpectedVersion` into the framework-free one.
#[must_use]
pub fn to_core_expected_version(expected: ExpectedVersion) -> CoreExpectedVersion {
    match expected {
        ExpectedVersion::Empty => CoreExpectedVersion::Empty,
        ExpectedVersion::Exact(version) => CoreExpectedVersion::Exact(version),
        // `Exists` and `Any` both mean "no precondition" for the PostgreSQL
        // store; the adapters only use Any/Empty/Exact today.
        ExpectedVersion::Any | ExpectedVersion::Exists => CoreExpectedVersion::Any,
    }
}

/// Map a SierraDB `CurrentVersion` to the canonical domain version.
#[must_use]
pub fn current_domain_version(current: CurrentVersion) -> AggregateVersion {
    match current {
        CurrentVersion::Current(version) => AggregateVersion(version + 1),
        CurrentVersion::Empty => AggregateVersion(0),
    }
}

/// Map a SierraDB `ExpectedVersion` to the canonical domain version (error
/// reporting only).
#[must_use]
pub fn expected_domain_version(expected: ExpectedVersion) -> AggregateVersion {
    match expected {
        ExpectedVersion::Exact(version) => AggregateVersion(version),
        ExpectedVersion::Empty | ExpectedVersion::Any | ExpectedVersion::Exists => {
            AggregateVersion::INITIAL
        }
    }
}

/// Convert a successful SierraDB execution into a [`CommandOutcome`].
pub fn map_sierra_outcome<E>(outcome: ExecuteResult<E>) -> Result<CommandOutcome, CommandError>
where
    E: Entity + Apply,
{
    match outcome {
        ExecuteResult::Executed(events) => {
            if events.is_empty() {
                Ok(CommandOutcome::Executed {
                    event_count: 0,
                    version: None,
                })
            } else {
                let last_stream_version = events
                    .last()
                    .map(|event| event.stream_version)
                    .ok_or_else(|| CommandError::from_domain(DomainError::conflict("empty")))?;
                Ok(CommandOutcome::Executed {
                    event_count: events.len(),
                    version: Some(AggregateVersion(last_stream_version + 1)),
                })
            }
        }
        ExecuteResult::Idempotent { current_version } => Ok(CommandOutcome::Idempotent {
            version: current_domain_version(current_version),
        }),
        ExecuteResult::PendingTransaction { .. } => Err(CommandError::from_domain(
            DomainError::conflict("pending transaction not supported"),
        )),
    }
}

/// Which event store one command adapter instance talks to.
///
/// Exactly one backend is active per process (ADR-044 §5 — no active-active
/// dual writes). `Sierra` is the rollback/soak path, `Postgres` is the
/// ADR-044 default.
#[derive(Clone, Debug)]
pub enum CommandBackend {
    /// SierraDB through the `kameo_es` command service (rollback path).
    Sierra(CommandService),
    /// PostgreSQL-native event store (`event_store` schema).
    Postgres(PgCommandRuntime),
}

/// The PostgreSQL command runtime: event store plus guarded executor.
#[derive(Clone, Debug)]
pub struct PgCommandRuntime {
    store: PgEventStore,
    executor: PgAggregateExecutor,
    pool: PgPool,
}

impl PgCommandRuntime {
    /// Build both views over the shared application pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            store: PgEventStore::new(pool.clone()),
            executor: PgAggregateExecutor::new(pool.clone()),
            pool,
        }
    }

    /// Borrow the plain event store.
    #[must_use]
    pub fn store(&self) -> &PgEventStore {
        &self.store
    }

    /// Borrow the guarded executor.
    #[must_use]
    pub fn executor(&self) -> &PgAggregateExecutor {
        &self.executor
    }

    /// Borrow the shared pool.
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

impl CommandBackend {
    /// Wrap a legacy `kameo_es` command service.
    #[must_use]
    pub fn sierra(cmd_service: CommandService) -> Self {
        Self::Sierra(cmd_service)
    }

    /// Build the PostgreSQL runtime over `pool`.
    #[must_use]
    pub fn postgres(pool: PgPool) -> Self {
        Self::Postgres(PgCommandRuntime::new(pool))
    }

    /// Whether this backend is the PostgreSQL one.
    #[must_use]
    pub fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres(_))
    }

    /// Borrow the PostgreSQL runtime, if this is the PostgreSQL backend.
    #[must_use]
    pub fn postgres_runtime(&self) -> Option<&PgCommandRuntime> {
        match self {
            Self::Postgres(runtime) => Some(runtime),
            Self::Sierra(_) => None,
        }
    }

    /// Borrow the legacy command service, if this is the SierraDB backend.
    #[must_use]
    pub fn sierra_service(&self) -> Option<&CommandService> {
        match self {
            Self::Sierra(service) => Some(service),
            Self::Postgres(_) => None,
        }
    }
}

impl fmt::Display for CommandBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sierra(_) => f.write_str("sierradb"),
            Self::Postgres(_) => f.write_str("postgres"),
        }
    }
}

/// Guard selected for the PostgreSQL append transaction.
enum DayGuard {
    Execution(ShootingDayId),
    Wrap(ShootingDayId),
}

/// Builder returned by [`BackendExecuteExt::execute`].
///
/// Mirrors the subset of the `kameo_es::command_service::Execute` builder the
/// adapters use, plus the PostgreSQL transaction guards.
pub struct BackendExecute<'a, E, C>
where
    E: Entity,
{
    backend: &'a CommandBackend,
    id: E::ID,
    command: C,
    expected: ExpectedVersion,
    metadata: Option<E::Metadata>,
    claim: Option<UniquenessClaim>,
    day_guard: Option<DayGuard>,
}

impl<E, C> BackendExecute<'_, E, C>
where
    E: Entity,
{
    /// Optimistic-concurrency precondition.
    #[must_use]
    pub fn expected_version(mut self, expected: ExpectedVersion) -> Self {
        self.expected = expected;
        self
    }

    /// Persisted audit metadata (`EventMetadata` for the domain entities).
    #[must_use]
    pub fn metadata(mut self, metadata: E::Metadata) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Insert a cross-aggregate uniqueness claim in the append transaction
    /// (PostgreSQL backend only; ignored by the SierraDB rollback path).
    #[must_use]
    pub fn uniqueness_claim(mut self, claim: UniquenessClaim) -> Self {
        self.claim = Some(claim);
        self
    }

    /// Guard a `SceneShoot` execution append against a wrapped/deleted day
    /// inside the append transaction (PostgreSQL backend only).
    #[must_use]
    pub fn day_wrap_guard(mut self, day_id: ShootingDayId) -> Self {
        self.day_guard = Some(DayGuard::Execution(day_id));
        self
    }

    /// Take the per-day advisory lock for a `WrapShootingDay` append inside
    /// the append transaction (PostgreSQL backend only).
    #[must_use]
    pub fn shooting_day_wrap(mut self, day_id: ShootingDayId) -> Self {
        self.day_guard = Some(DayGuard::Wrap(day_id));
        self
    }
}

/// Extension trait providing the `execute` entry point for a
/// [`CommandBackend`].
///
/// Implemented for every `kameo_es::Entity` so the adapter call sites can keep
/// the `KameoEntityBridge::<A>::execute(&self.commands, id, command)` shape.
pub trait BackendExecuteExt<'a, E, C, T>: Sized
where
    E: Entity + Command<C>,
    C: CommandName,
{
    /// Start building a command execution against `backend`.
    fn execute(backend: T, id: E::ID, command: C) -> BackendExecute<'a, E, C>;
}

impl<'a, E, C> BackendExecuteExt<'a, E, C, &'a CommandBackend> for E
where
    E: Entity<Metadata = EventMetadata>
        + Command<C>
        + Apply
        + Clone
        + Default
        + Send
        + Sync
        + 'static,
    E::ID: fmt::Debug,
    E::Event: Clone,
    E::Error: Into<DomainError> + Send + Sync + 'static,
    C: CommandName + fmt::Debug + Clone + Send + Sync + 'static,
{
    fn execute(backend: &'a CommandBackend, id: E::ID, command: C) -> BackendExecute<'a, E, C> {
        BackendExecute {
            backend,
            id,
            command,
            expected: ExpectedVersion::Any,
            metadata: None,
            claim: None,
            day_guard: None,
        }
    }
}

impl<E, C> IntoFuture for BackendExecute<'_, E, C>
where
    E: Entity<Metadata = EventMetadata>
        + Command<C>
        + Apply
        + Clone
        + Default
        + Send
        + Sync
        + 'static,
    E::ID: fmt::Debug,
    E::Event: Clone,
    E::Error: Into<DomainError> + Send + Sync + 'static,
    C: CommandName + fmt::Debug + Clone + Send + Sync + 'static,
{
    type Output = Result<CommandOutcome, CommandError>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        let backend = self.backend.clone();
        let id = self.id;
        let command = self.command;
        let expected = self.expected;
        let metadata = self.metadata;
        let claim = self.claim;
        let day_guard = self.day_guard;
        async move {
            let inner = BackendExecuteOwned::<E, C> {
                id,
                command,
                expected,
                metadata,
                claim,
                day_guard,
            };
            inner.run(&backend).await
        }
        .boxed()
    }
}

/// Owned form of the builder fields so the future can be `'static`.
struct BackendExecuteOwned<E: Entity, C> {
    id: E::ID,
    command: C,
    expected: ExpectedVersion,
    metadata: Option<E::Metadata>,
    claim: Option<UniquenessClaim>,
    day_guard: Option<DayGuard>,
}

impl<E, C> BackendExecuteOwned<E, C>
where
    E: Entity<Metadata = EventMetadata>
        + Command<C>
        + Apply
        + Clone
        + Default
        + Send
        + Sync
        + 'static,
    E::ID: fmt::Debug,
    E::Event: Clone,
    E::Error: Into<DomainError> + Send + Sync + 'static,
    C: CommandName + fmt::Debug + Clone + Send + Sync + 'static,
{
    async fn run(self, backend: &CommandBackend) -> Result<CommandOutcome, CommandError> {
        match backend {
            CommandBackend::Sierra(cmd_service) => self.run_sierra(cmd_service).await,
            CommandBackend::Postgres(runtime) => self.run_postgres(runtime).await,
        }
    }

    async fn run_sierra(
        self,
        cmd_service: &CommandService,
    ) -> Result<CommandOutcome, CommandError> {
        let builder =
            <E as kameo_es::command_service::ExecuteExt<'_, E, C, &CommandService>>::execute(
                cmd_service,
                self.id,
                self.command,
            );
        let mut builder = builder.expected_version(self.expected);
        if let Some(metadata) = self.metadata {
            builder = builder.metadata(metadata);
        }
        match builder.await {
            Ok(outcome) => map_sierra_outcome::<E>(outcome),
            Err(error) => Err(CommandError::from_sierra(error)),
        }
    }

    async fn run_postgres(
        self,
        runtime: &PgCommandRuntime,
    ) -> Result<CommandOutcome, CommandError> {
        const MAX_ANY_RETRIES: usize = 16;
        let stream_id = stream_id_for(E::category(), &self.id);
        let metadata = self.metadata.unwrap_or_default();
        let protects_replayed_version = matches!(
            self.expected,
            ExpectedVersion::Any | ExpectedVersion::Exists
        );

        for attempt in 0..=MAX_ANY_RETRIES {
            let history = runtime
                .store()
                .read_stream(&stream_id)
                .await
                .map_err(CommandError::from_domain)?;

            let mut entity = E::default();
            for stored in &history {
                let event: E::Event = serde_json::from_slice(&stored.payload).map_err(|error| {
                    CommandError::from_domain(DomainError::internal(format!(
                        "pg command backend: decode stream {stream_id} event {}: {error}",
                        stored.event_type
                    )))
                })?;
                Apply::apply(
                    &mut entity,
                    event,
                    Metadata {
                        causation_command: None,
                        causation_event: None,
                        data: Some(stored.metadata.clone()),
                    },
                );
            }

            let domain_version = AggregateVersion(u64::try_from(history.len()).unwrap_or(u64::MAX));
            validate_expected_version(self.expected, domain_version)?;

            let causation_tracking = HashMap::new();
            let kameo_metadata = Metadata {
                causation_command: Some(Cow::Borrowed(C::command_name())),
                causation_event: None,
                data: Some(metadata.clone()),
            };

            let is_idempotent = Command::<C>::is_idempotent(
                &entity,
                &self.command,
                Context {
                    metadata: &kameo_metadata,
                    causation_tracking: &causation_tracking,
                    time: Timestamp::now(),
                    executed_at: Instant::now(),
                },
            );
            if is_idempotent {
                return Ok(CommandOutcome::Idempotent {
                    version: domain_version,
                });
            }

            let events = Command::<C>::handle(
                &entity,
                self.command.clone(),
                Context {
                    metadata: &kameo_metadata,
                    causation_tracking: &causation_tracking,
                    time: Timestamp::now(),
                    executed_at: Instant::now(),
                },
            )
            .map_err(|error| CommandError::from_domain(error.into()))?;

            if events.is_empty() {
                return Ok(CommandOutcome::Executed {
                    event_count: 0,
                    version: None,
                });
            }

            let encoded: Result<Vec<(String, Vec<u8>)>, CommandError> = events
                .iter()
                .map(|event| {
                    let event_type = event.event_type().to_owned();
                    let payload = serde_json::to_vec(event).map_err(|error| {
                        CommandError::from_domain(DomainError::internal(format!(
                            "pg command backend: serialize event {event_type}: {error}"
                        )))
                    })?;
                    Ok((event_type, payload))
                })
                .collect();
            let encoded = encoded?;
            let event_count = encoded.len();
            let expected = if protects_replayed_version {
                replayed_expected_version(history.len())?
            } else {
                to_core_expected_version(self.expected)
            };
            let request = crate::pg_event_store::AppendRequest {
                stream_id: &stream_id,
                category: E::category(),
                expected,
                events: &encoded,
                metadata: &metadata,
            };

            let appended = if let Some(claim) = &self.claim {
                runtime
                    .executor()
                    .append_with_uniqueness_claim(request, claim)
                    .await
            } else if let Some(guard) = &self.day_guard {
                match guard {
                    DayGuard::Execution(day_id) => {
                        runtime
                            .executor()
                            .append_with_day_wrap_guard(request, *day_id)
                            .await
                    }
                    DayGuard::Wrap(day_id) => {
                        runtime
                            .executor()
                            .append_shooting_day_wrap(request, *day_id)
                            .await
                    }
                }
            } else {
                runtime
                    .store()
                    .append_to_stream(&stream_id, E::category(), expected, &encoded, &metadata)
                    .await
            };

            match appended {
                Ok(appended) => {
                    return Ok(CommandOutcome::Executed {
                        event_count,
                        version: Some(AggregateVersion(appended.new_version + 1)),
                    });
                }
                Err(DomainError::VersionConflict { .. })
                    if protects_replayed_version && attempt < MAX_ANY_RETRIES => {}
                Err(error) => return Err(CommandError::from_domain(error)),
            }
        }

        Err(CommandError::from_domain(DomainError::conflict(
            "pg command backend: replayed-version CAS retry budget exhausted",
        )))
    }
}

/// Validate the caller's `ExpectedVersion` against the replayed stream before
/// idempotence/handling short-circuits (the append-time check remains the
/// concurrent-change backstop).
fn validate_expected_version(
    expected: ExpectedVersion,
    domain_version: AggregateVersion,
) -> Result<(), CommandError> {
    match expected {
        ExpectedVersion::Empty if domain_version.0 > 0 => {
            Err(CommandError::from_domain(DomainError::VersionConflict {
                expected: AggregateVersion::INITIAL,
                current: domain_version,
            }))
        }
        ExpectedVersion::Exact(stream_version) => {
            let expected_domain = AggregateVersion(stream_version.saturating_add(1));
            if domain_version == expected_domain {
                Ok(())
            } else {
                Err(CommandError::from_domain(DomainError::VersionConflict {
                    expected: expected_domain,
                    current: domain_version,
                }))
            }
        }
        ExpectedVersion::Empty | ExpectedVersion::Any | ExpectedVersion::Exists => Ok(()),
    }
}

/// Use the replayed stream version as the append CAS precondition for `Any`
/// commands (zero-based stream version; `Empty` for a fresh stream).
fn replayed_expected_version(history_len: usize) -> Result<CoreExpectedVersion, CommandError> {
    if history_len == 0 {
        return Ok(CoreExpectedVersion::Empty);
    }
    let stream_version = u64::try_from(history_len.saturating_sub(1)).map_err(|_| {
        CommandError::from_domain(DomainError::internal(
            "pg command backend: replay history exceeds u64 stream version",
        ))
    })?;
    Ok(CoreExpectedVersion::Exact(stream_version))
}

#[cfg(test)]
mod tests {
    use super::{
        CommandError, replayed_expected_version, to_core_expected_version,
        validate_expected_version,
    };
    use breakdown_core::error::DomainError;
    use breakdown_core::es::ExpectedVersion as CoreExpectedVersion;
    use breakdown_core::shared::AggregateVersion;
    use sierradb_client::ExpectedVersion;

    #[test]
    fn expected_version_is_validated_before_handling() {
        assert!(validate_expected_version(ExpectedVersion::Empty, AggregateVersion(0)).is_ok());
        assert!(matches!(
            validate_expected_version(ExpectedVersion::Empty, AggregateVersion(2))
                .expect_err("non-empty stream rejects Empty"),
            CommandError {
                domain: DomainError::VersionConflict { .. },
                ..
            }
        ));
        assert!(validate_expected_version(ExpectedVersion::Exact(1), AggregateVersion(2)).is_ok());
        assert!(matches!(
            validate_expected_version(ExpectedVersion::Exact(1), AggregateVersion(3))
                .expect_err("stale exact version rejects"),
            CommandError {
                domain: DomainError::VersionConflict { .. },
                ..
            }
        ));
        assert!(validate_expected_version(ExpectedVersion::Any, AggregateVersion(3)).is_ok());
    }

    #[test]
    fn replayed_version_drives_any_cas_precondition() {
        assert_eq!(
            replayed_expected_version(0).expect("empty"),
            CoreExpectedVersion::Empty
        );
        assert_eq!(
            replayed_expected_version(1).expect("one event"),
            CoreExpectedVersion::Exact(0)
        );
        assert_eq!(
            replayed_expected_version(4).expect("four events"),
            CoreExpectedVersion::Exact(3)
        );
        assert_eq!(
            to_core_expected_version(ExpectedVersion::Any),
            CoreExpectedVersion::Any
        );
    }
}
