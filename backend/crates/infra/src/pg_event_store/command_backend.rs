// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Command execution over the PostgreSQL event store (ADR-044).
//!
//! The `*CommandsImpl` adapters dispatch commands through [`CommandBackend`]
//! using the framework-free `core::es` traits ([`Aggregate`],
//! [`CommandName`], [`HandleCommand`]). One execution replays the stream,
//! validates the `ExpectedVersion` precondition, checks the state-based
//! idempotency hook, calls the aggregate handler, serializes the emitted
//! events as the canonical JSON wire form and appends them — optionally behind
//! the atomic uniqueness claim or shooting-day wrap guard of
//! [`PgAggregateExecutor`].

use std::fmt;
use std::future::IntoFuture;

use breakdown_core::error::DomainError;
use breakdown_core::es::{
    Aggregate, AppendResult, CommandName, EventStore as _, ExpectedVersion, HandleCommand,
    StoredEvent,
};
use breakdown_core::shared::{AggregateVersion, EventMetadata, ShootingDayId};
use futures::FutureExt;
use futures::future::BoxFuture;
use sqlx::PgPool;

use crate::pg_event_store::{PgAggregateExecutor, PgEventStore, UniquenessClaim, stream_id_for};

/// Error surface of a backend command execution.
#[derive(Debug)]
pub struct CommandError {
    /// The error to propagate to the caller.
    pub domain: DomainError,
}

impl CommandError {
    /// Build a command failure from a domain error.
    #[must_use]
    pub fn from_domain(domain: DomainError) -> Self {
        Self { domain }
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

/// The single command backend (PostgreSQL event store, ADR-044).
#[derive(Clone, Debug)]
pub struct CommandBackend {
    runtime: PgCommandRuntime,
}

impl CommandBackend {
    /// Build the runtime over `pool`.
    #[must_use]
    pub fn postgres(pool: PgPool) -> Self {
        Self {
            runtime: PgCommandRuntime::new(pool),
        }
    }

    /// Borrow the PostgreSQL runtime.
    #[must_use]
    pub fn postgres_runtime(&self) -> &PgCommandRuntime {
        &self.runtime
    }
}

impl fmt::Display for CommandBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("postgres")
    }
}

/// Guard selected for the PostgreSQL append transaction.
enum DayGuard {
    Execution(ShootingDayId),
    Wrap(ShootingDayId),
}

/// Builder returned by [`BackendExecuteExt::execute`].
pub struct BackendExecute<'a, A, C>
where
    A: Aggregate,
{
    backend: &'a CommandBackend,
    id: A::Id,
    command: C,
    expected: ExpectedVersion,
    metadata: Option<EventMetadata>,
    claim: Option<UniquenessClaim>,
    day_guard: Option<DayGuard>,
}

impl<A, C> BackendExecute<'_, A, C>
where
    A: Aggregate,
{
    /// Optimistic-concurrency precondition.
    #[must_use]
    pub fn expected_version(mut self, expected: ExpectedVersion) -> Self {
        self.expected = expected;
        self
    }

    /// Persisted audit metadata (`EventMetadata` for the domain entities).
    #[must_use]
    pub fn metadata(mut self, metadata: EventMetadata) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Insert a cross-aggregate uniqueness claim in the append transaction.
    #[must_use]
    pub fn uniqueness_claim(mut self, claim: UniquenessClaim) -> Self {
        self.claim = Some(claim);
        self
    }

    /// Guard a `SceneShoot` execution append against a wrapped/deleted day
    /// inside the append transaction.
    #[must_use]
    pub fn day_wrap_guard(mut self, day_id: ShootingDayId) -> Self {
        self.day_guard = Some(DayGuard::Execution(day_id));
        self
    }

    /// Take the per-day advisory lock for a `WrapShootingDay` append inside
    /// the append transaction.
    #[must_use]
    pub fn shooting_day_wrap(mut self, day_id: ShootingDayId) -> Self {
        self.day_guard = Some(DayGuard::Wrap(day_id));
        self
    }
}

/// Extension trait providing the `execute` entry point for a
/// [`CommandBackend`].
pub trait BackendExecuteExt<'a, A, C, T>: Sized
where
    A: Aggregate + HandleCommand<C>,
    C: CommandName,
{
    /// Start building a command execution against `backend`.
    fn execute(backend: T, id: A::Id, command: C) -> BackendExecute<'a, A, C>;
}

impl<'a, A, C> BackendExecuteExt<'a, A, C, &'a CommandBackend> for A
where
    A: Aggregate + HandleCommand<C> + Send + Sync + 'static,
    A::Id: fmt::Display + fmt::Debug + Send + Sync + 'static,
    A::Event: Send + Sync + 'static,
    <A as HandleCommand<C>>::Error: Into<DomainError> + Send + Sync + 'static,
    C: CommandName + fmt::Debug + Clone + Send + Sync + 'static,
{
    fn execute(backend: &'a CommandBackend, id: A::Id, command: C) -> BackendExecute<'a, A, C> {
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

impl<A, C> IntoFuture for BackendExecute<'_, A, C>
where
    A: Aggregate + HandleCommand<C> + Send + Sync + 'static,
    A::Id: fmt::Display + fmt::Debug + Send + Sync + 'static,
    A::Event: Send + Sync + 'static,
    <A as HandleCommand<C>>::Error: Into<DomainError> + Send + Sync + 'static,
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
            let inner = BackendExecuteOwned::<A, C> {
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
struct BackendExecuteOwned<A: Aggregate, C> {
    id: A::Id,
    command: C,
    expected: ExpectedVersion,
    metadata: Option<EventMetadata>,
    claim: Option<UniquenessClaim>,
    day_guard: Option<DayGuard>,
}

impl<A, C> BackendExecuteOwned<A, C>
where
    A: Aggregate + HandleCommand<C> + Send + Sync + 'static,
    A::Id: fmt::Display + fmt::Debug + Send + Sync + 'static,
    A::Event: Send + Sync + 'static,
    <A as HandleCommand<C>>::Error: Into<DomainError> + Send + Sync + 'static,
    C: CommandName + fmt::Debug + Clone + Send + Sync + 'static,
{
    async fn run(self, backend: &CommandBackend) -> Result<CommandOutcome, CommandError> {
        const MAX_ANY_RETRIES: usize = 16;
        let runtime = backend.postgres_runtime();
        let stream_id = stream_id_for(A::category(), &self.id);
        let metadata = self.metadata.unwrap_or_default();
        let protects_replayed_version = matches!(self.expected, ExpectedVersion::Any);

        for attempt in 0..=MAX_ANY_RETRIES {
            let history = runtime
                .store()
                .read_stream(&stream_id)
                .await
                .map_err(CommandError::from_domain)?;
            let domain_version = replay_domain_version(&history)?;

            let mut entity = A::default();
            for stored in &history {
                let event: A::Event = decode_event::<A::Event>(stored)?;
                A::apply(&mut entity, &event, &stored.metadata);
            }

            validate_expected_version(self.expected, domain_version)?;

            if A::is_idempotent_with_metadata(&entity, &self.command, domain_version.0, &metadata) {
                return Ok(CommandOutcome::Idempotent {
                    version: domain_version,
                });
            }

            let events =
                A::handle_with_metadata(&entity, self.command.clone(), domain_version.0, &metadata)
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
                    let event_type = breakdown_core::es::DomainEvent::event_type(event).to_owned();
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
                self.expected
            };
            let request = crate::pg_event_store::AppendRequest {
                stream_id: &stream_id,
                category: A::category(),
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
                    .append_to_stream(&stream_id, A::category(), expected, &encoded, &metadata)
                    .await
            };

            match appended {
                Ok(appended) => return Ok(executed_outcome(event_count, appended)),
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

/// Rebuild the canonical domain version from the number of stored events.
fn replay_domain_version(history: &[StoredEvent]) -> Result<AggregateVersion, CommandError> {
    u64::try_from(history.len())
        .map(AggregateVersion)
        .map_err(|_| {
            CommandError::from_domain(DomainError::internal(
                "pg command backend: replay history exceeds u64 domain version",
            ))
        })
}

/// Decode one stored event payload.
fn decode_event<E: serde::de::DeserializeOwned>(stored: &StoredEvent) -> Result<E, CommandError> {
    serde_json::from_slice(&stored.payload).map_err(|error| {
        CommandError::from_domain(DomainError::internal(format!(
            "pg command backend: decode stream {} event {}: {error}",
            stored.stream_id, stored.event_type
        )))
    })
}

/// Build the outcome of a successful append.
fn executed_outcome(event_count: usize, appended: AppendResult) -> CommandOutcome {
    CommandOutcome::Executed {
        event_count,
        version: Some(AggregateVersion(appended.new_version + 1)),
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
        ExpectedVersion::Empty | ExpectedVersion::Any => Ok(()),
    }
}

/// Use the replayed stream version as the append CAS precondition for `Any`
/// commands (zero-based stream version; `Empty` for a fresh stream).
fn replayed_expected_version(history_len: usize) -> Result<ExpectedVersion, CommandError> {
    if history_len == 0 {
        return Ok(ExpectedVersion::Empty);
    }
    let stream_version = u64::try_from(history_len.saturating_sub(1)).map_err(|_| {
        CommandError::from_domain(DomainError::internal(
            "pg command backend: replay history exceeds u64 stream version",
        ))
    })?;
    Ok(ExpectedVersion::Exact(stream_version))
}

#[cfg(test)]
mod tests {
    use super::{CommandError, replayed_expected_version, validate_expected_version};
    use breakdown_core::error::DomainError;
    use breakdown_core::es::ExpectedVersion;
    use breakdown_core::shared::AggregateVersion;

    #[test]
    fn expected_version_is_validated_before_handling() {
        assert!(validate_expected_version(ExpectedVersion::Empty, AggregateVersion(0)).is_ok());
        assert!(matches!(
            validate_expected_version(ExpectedVersion::Empty, AggregateVersion(2))
                .expect_err("non-empty stream rejects Empty"),
            CommandError {
                domain: DomainError::VersionConflict { .. },
            }
        ));
        assert!(validate_expected_version(ExpectedVersion::Exact(1), AggregateVersion(2)).is_ok());
        assert!(matches!(
            validate_expected_version(ExpectedVersion::Exact(1), AggregateVersion(3))
                .expect_err("stale exact version rejects"),
            CommandError {
                domain: DomainError::VersionConflict { .. },
            }
        ));
        assert!(validate_expected_version(ExpectedVersion::Any, AggregateVersion(3)).is_ok());
    }

    #[test]
    fn replayed_version_drives_any_cas_precondition() {
        assert_eq!(
            replayed_expected_version(0).expect("empty"),
            ExpectedVersion::Empty
        );
        assert_eq!(
            replayed_expected_version(1).expect("one event"),
            ExpectedVersion::Exact(0)
        );
        assert_eq!(
            replayed_expected_version(4).expect("four events"),
            ExpectedVersion::Exact(3)
        );
    }
}
