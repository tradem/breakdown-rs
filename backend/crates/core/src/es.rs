// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Framework-free Event Sourcing ports (ADR-044).
//!
//! The domain owns its event-sourcing vocabulary here: aggregates, events,
//! command handling, the expected-version contract and the event-store port.
//! Nothing in this module may import an actor framework, `sqlx` or
//! shared-ownership primitives (`Arc`/`Rc`/`RefCell`) — aggregates are
//! uniquely owned plain data, and the framework details stay behind the
//! adapters in `crates/infra`.

use async_trait::async_trait;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::DomainError;
use crate::shared::EventMetadata;

/// A persisted domain event.
///
/// `event_type` is the stable discriminator written to the event store; it
/// must not change for already-persisted payloads (ADR-002).
pub trait DomainEvent: Serialize + DeserializeOwned + Send + Sync + 'static {
    /// Stable snake-free event name (e.g. `SeasonCreated`).
    fn event_type(&self) -> &'static str;
}

/// The stable name of a command, used for idempotency and audit bookkeeping.
pub trait CommandName {
    /// Stable name of the command (e.g. `rename_season`).
    fn command_name() -> &'static str;
}

/// An event-sourced aggregate rebuilt by replaying its events.
pub trait Aggregate: Default + Send + Sync + 'static {
    /// Identifier type of the aggregate (UUIDv7 in production).
    type Id: Send + Sync + 'static;
    /// Event type emitted and consumed by this aggregate.
    type Event: DomainEvent;

    /// The snake_case category name; it must not contain hyphens.
    fn category() -> &'static str;

    /// Rebuild state from one event. Must be idempotent: projectors and
    /// readers redeliver events.
    fn apply(&mut self, event: &Self::Event, meta: &EventMetadata);
}

/// Command handling for an [`Aggregate`].
///
/// `version` uses the canonical **domain version** convention: the number of
/// events already applied to the aggregate — `0` for an empty stream and `N`
/// after `N` applied events (the 1-based `AggregateVersion` of the last applied
/// event). This is deliberately not the zero-based storage `stream_version` of
/// [`StoredEvent`] or [`EventStore::stream_version`]: adapters translate
/// `domain_version = stream_version + 1` at the boundary. Aggregates must not
/// mutate state in `handle`; they only validate and return the events to
/// append.
pub trait HandleCommand<C: CommandName>: Aggregate {
    /// Error type returned when a command violates an aggregate invariant.
    type Error: Send + Sync + 'static;

    /// Validate `cmd` against the current state (rebuilt by [`Aggregate`])
    /// and return the events to append. `version` is the canonical domain
    /// version (number of applied events; `0` when empty).
    fn handle(&self, cmd: C, version: u64) -> Result<Vec<Self::Event>, Self::Error>;

    /// Metadata-aware variant of [`HandleCommand::handle`], used by adapters
    /// that carry trusted command metadata (e.g. the authenticated actor in
    /// [`EventMetadata::actor`] required by membership departure). Defaults to
    /// delegating to [`HandleCommand::handle`]; aggregates that read metadata
    /// override this method.
    fn handle_with_metadata(
        &self,
        cmd: C,
        version: u64,
        _metadata: &EventMetadata,
    ) -> Result<Vec<Self::Event>, Self::Error> {
        self.handle(cmd, version)
    }

    /// Whether `cmd` is a no-op for the current state (duplicate or
    /// out-of-order delivery). `version` follows the same canonical domain
    /// version convention as [`HandleCommand::handle`]. Defaults to `false`.
    fn is_idempotent(&self, _cmd: &C, _version: u64) -> bool {
        false
    }

    /// Metadata-aware variant of [`HandleCommand::is_idempotent`]; defaults to
    /// delegating to [`HandleCommand::is_idempotent`].
    fn is_idempotent_with_metadata(
        &self,
        cmd: &C,
        version: u64,
        _metadata: &EventMetadata,
    ) -> bool {
        self.is_idempotent(cmd, version)
    }
}

/// Optimistic-concurrency precondition for an event-store append.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedVersion {
    /// Append regardless of the current stream version.
    Any,
    /// The stream must not exist yet.
    Empty,
    /// The stream must be at exactly this zero-based stream version.
    Exact(u64),
}

/// One event read from the event store.
#[derive(Debug, Clone)]
pub struct StoredEvent {
    /// Strict global ordering position across all streams.
    pub global_position: i64,
    /// UUIDv7 event identity.
    pub event_id: uuid::Uuid,
    /// Stream the event belongs to.
    pub stream_id: String,
    /// Zero-based position of this event inside its stream (first event = 0).
    pub stream_version: u64,
    /// Aggregate category owning the stream.
    pub category: String,
    /// Stable event type discriminator.
    pub event_type: String,
    /// Serialized event payload.
    pub payload: Vec<u8>,
    /// Audit metadata persisted alongside the payload.
    pub metadata: EventMetadata,
    /// Instant at which the event was recorded.
    pub recorded_at: jiff::Timestamp,
}

/// Result of a successful stream append.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppendResult {
    /// Zero-based stream version of the last event appended to the stream.
    pub new_version: u64,
    /// Global position assigned to the last appended event.
    pub last_global_position: i64,
}

/// Storage port for event streams.
#[async_trait]
pub trait EventStore: Send + Sync {
    /// Read every event of `stream_id` in stream order. Each
    /// [`StoredEvent::stream_version`] is zero-based.
    async fn read_stream(&self, stream_id: &str) -> Result<Vec<StoredEvent>, DomainError>;

    /// Append `events` (each `(event_type, payload)`) to `stream_id` after
    /// validating `expected`.
    async fn append_to_stream(
        &self,
        stream_id: &str,
        category: &str,
        expected: ExpectedVersion,
        events: &[(String, Vec<u8>)],
        metadata: &EventMetadata,
    ) -> Result<AppendResult, DomainError>;

    /// Return the current zero-based stream version of `stream_id`, or `None`
    /// when the stream does not exist.
    async fn stream_version(&self, stream_id: &str) -> Result<Option<u64>, DomainError>;
}

/// Test harness helper replacing the framework's `GivenEntity` harness.
///
/// Replays events into a fresh aggregate and drives commands against it
/// without an event store. The tracked `version` follows the canonical
/// domain-version convention of [`HandleCommand::handle`]: the number of
/// applied events (`0` for an empty stream, `N` after `N` events), not the
/// zero-based storage stream version.
#[derive(Debug)]
pub struct GivenAggregate<A: Aggregate> {
    aggregate: A,
    version: u64,
}

impl<A: Aggregate> GivenAggregate<A> {
    /// Replay `events` into a fresh aggregate and return the ready state.
    pub fn given_events(events: impl Into<Vec<A::Event>>) -> Self {
        let events = events.into();
        let meta = EventMetadata::default();
        let mut aggregate = A::default();
        for event in &events {
            aggregate.apply(event, &meta);
        }
        Self {
            aggregate,
            version: events.len() as u64,
        }
    }

    /// Borrow the replayed aggregate state.
    pub fn aggregate(&self) -> &A {
        &self.aggregate
    }

    /// The tracked canonical domain version (number of replayed events,
    /// starting at `0` for an empty stream).
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Execute `cmd` against the replayed state, awaiting an expectation.
    pub fn when_command<C>(self, cmd: C) -> WhenCommand<A, C>
    where
        A: HandleCommand<C>,
        C: CommandName,
    {
        self.when_command_with_metadata(cmd, &EventMetadata::default())
    }

    /// Execute `cmd` against the replayed state with explicit trusted command
    /// metadata (for example the authenticated actor required by membership
    /// departure), awaiting an expectation.
    pub fn when_command_with_metadata<C>(
        self,
        cmd: C,
        metadata: &EventMetadata,
    ) -> WhenCommand<A, C>
    where
        A: HandleCommand<C>,
        C: CommandName,
    {
        let idempotent = self
            .aggregate
            .is_idempotent_with_metadata(&cmd, self.version, metadata);
        let result = if idempotent {
            Ok(Vec::new())
        } else {
            self.aggregate
                .handle_with_metadata(cmd, self.version, metadata)
        };
        WhenCommand {
            given: self,
            result,
            idempotent,
        }
    }
}

/// Outcome of [`GivenAggregate::when_command`], awaiting an expectation.
pub struct WhenCommand<A, C>
where
    A: Aggregate + HandleCommand<C>,
    C: CommandName,
{
    given: GivenAggregate<A>,
    result: Result<Vec<A::Event>, <A as HandleCommand<C>>::Error>,
    idempotent: bool,
}

impl<A, C> WhenCommand<A, C>
where
    A: Aggregate + HandleCommand<C>,
    C: CommandName,
{
    /// Assert that the command emitted exactly `expected` events, apply them
    /// and return the resulting state for further chaining.
    pub fn expect_events(self, expected: impl Into<Vec<A::Event>>) -> GivenAggregate<A>
    where
        A::Event: PartialEq + std::fmt::Debug,
    {
        assert!(self.result.is_ok(), "expected command to succeed");
        let events = self.result.unwrap_or_default();
        let expected = expected.into();
        assert_eq!(events, expected, "wrong events returned");

        let mut given = self.given;
        let meta = EventMetadata::default();
        for event in &events {
            given.aggregate.apply(event, &meta);
        }
        given.version += events.len() as u64;
        given
    }

    /// Assert that the command failed with `expected` and return the state
    /// unchanged.
    pub fn expect_err(self, expected: &<A as HandleCommand<C>>::Error) -> GivenAggregate<A>
    where
        <A as HandleCommand<C>>::Error: PartialEq + std::fmt::Debug,
    {
        assert!(self.result.is_err(), "expected command to return an error");
        let Err(err) = self.result else {
            return self.given;
        };
        assert_eq!(&err, expected);
        self.given
    }

    /// Assert that the command is idempotent for the current state and emits
    /// no events.
    pub fn expect_idempotent(self) -> GivenAggregate<A> {
        assert!(self.idempotent, "expected command to be idempotent");
        assert!(
            matches!(self.result, Ok(ref events) if events.is_empty()),
            "expected an idempotent command to emit no events"
        );
        self.given
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    enum CounterEvent {
        Added { delta: i64 },
    }

    impl DomainEvent for CounterEvent {
        fn event_type(&self) -> &'static str {
            match self {
                Self::Added { .. } => "CounterAdded",
            }
        }
    }

    #[derive(Debug, Default)]
    struct Counter {
        total: i64,
    }

    impl Aggregate for Counter {
        type Id = uuid::Uuid;
        type Event = CounterEvent;

        fn category() -> &'static str {
            // Test fixture: not a production aggregate, so the category is not
            // registered in `dev_reset::classification`.
            let category: &'static str = "counter";
            category
        }

        fn apply(&mut self, event: &Self::Event, _meta: &EventMetadata) {
            match event {
                CounterEvent::Added { delta } => self.total += delta,
            }
        }
    }

    #[derive(Debug, Clone)]
    struct Add {
        delta: i64,
    }

    impl CommandName for Add {
        fn command_name() -> &'static str {
            "add"
        }
    }

    #[derive(Debug, Clone)]
    struct AddIfBelow {
        delta: i64,
        limit: i64,
    }

    impl CommandName for AddIfBelow {
        fn command_name() -> &'static str {
            "add_if_below"
        }
    }

    #[derive(Debug, Clone)]
    struct RecordVersion;

    impl CommandName for RecordVersion {
        fn command_name() -> &'static str {
            "record_version"
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum CounterError {
        LimitReached,
    }

    impl HandleCommand<Add> for Counter {
        type Error = CounterError;

        fn handle(&self, cmd: Add, _version: u64) -> Result<Vec<CounterEvent>, Self::Error> {
            Ok(vec![CounterEvent::Added { delta: cmd.delta }])
        }
    }

    impl HandleCommand<AddIfBelow> for Counter {
        type Error = CounterError;

        fn handle(&self, cmd: AddIfBelow, _version: u64) -> Result<Vec<CounterEvent>, Self::Error> {
            // Would fail whenever the command is accepted as idempotent, so
            // `expect_idempotent` proves `when_command` short-circuits before
            // calling `handle`.
            if cmd.delta == 0 {
                return Err(CounterError::LimitReached);
            }
            if self.total >= cmd.limit {
                return Err(CounterError::LimitReached);
            }
            Ok(vec![CounterEvent::Added { delta: cmd.delta }])
        }

        fn is_idempotent(&self, cmd: &AddIfBelow, _version: u64) -> bool {
            cmd.delta == 0
        }
    }

    impl HandleCommand<RecordVersion> for Counter {
        type Error = CounterError;

        fn handle(
            &self,
            _cmd: RecordVersion,
            version: u64,
        ) -> Result<Vec<CounterEvent>, Self::Error> {
            Ok(vec![CounterEvent::Added {
                delta: i64::try_from(version).unwrap_or(i64::MAX),
            }])
        }
    }

    #[test]
    fn given_events_replays_state_and_tracks_version() {
        let given = GivenAggregate::<Counter>::given_events(vec![
            CounterEvent::Added { delta: 5 },
            CounterEvent::Added { delta: 3 },
        ]);

        assert_eq!(given.aggregate().total, 8);
        assert_eq!(given.version(), 2);
    }

    #[test]
    fn given_events_accepts_empty_state() {
        let given = GivenAggregate::<Counter>::given_events(Vec::new());

        assert_eq!(given.aggregate().total, 0);
        assert_eq!(given.version(), 0);

        // Empty stream hands version 0 to the command hook.
        let given = given
            .when_command(RecordVersion)
            .expect_events(vec![CounterEvent::Added { delta: 0 }]);
        assert_eq!(given.aggregate().total, 0);
        assert_eq!(given.version(), 1);
    }

    #[test]
    fn when_command_applies_emitted_events_and_advances_version() {
        let given = GivenAggregate::<Counter>::given_events(vec![CounterEvent::Added { delta: 5 }])
            .when_command(Add { delta: 3 })
            .expect_events(vec![CounterEvent::Added { delta: 3 }]);

        assert_eq!(given.aggregate().total, 8);
        assert_eq!(given.version(), 2);

        // Chaining sees both the replayed and the emitted event.
        let given = given
            .when_command(Add { delta: 2 })
            .expect_events(vec![CounterEvent::Added { delta: 2 }]);
        assert_eq!(given.aggregate().total, 10);
        assert_eq!(given.version(), 3);
    }

    #[test]
    fn when_command_passes_tracked_version_to_handle() {
        let given = GivenAggregate::<Counter>::given_events(vec![
            CounterEvent::Added { delta: 1 },
            CounterEvent::Added { delta: 1 },
        ])
        .when_command(RecordVersion)
        .expect_events(vec![CounterEvent::Added { delta: 2 }]);

        assert_eq!(given.version(), 3);
    }

    #[test]
    fn idempotent_command_skips_handle_and_emits_nothing() {
        let given = GivenAggregate::<Counter>::given_events(vec![CounterEvent::Added { delta: 4 }])
            .when_command(AddIfBelow { delta: 0, limit: 0 })
            .expect_idempotent();

        assert_eq!(given.aggregate().total, 4);
        assert_eq!(given.version(), 1);
    }

    #[test]
    fn expect_err_returns_error_and_leaves_state_unchanged() {
        let given = GivenAggregate::<Counter>::given_events(vec![CounterEvent::Added { delta: 5 }])
            .when_command(AddIfBelow { delta: 1, limit: 5 })
            .expect_err(&CounterError::LimitReached);

        assert_eq!(given.aggregate().total, 5);
        assert_eq!(given.version(), 1);
    }

    #[test]
    fn metadata_hooks_default_to_metadata_free_hooks() {
        let counter = Counter { total: 2 };
        let meta = EventMetadata::default();

        assert_eq!(
            counter.handle_with_metadata(Add { delta: 3 }, 2, &meta),
            counter.handle(Add { delta: 3 }, 2)
        );
        assert!(counter.is_idempotent_with_metadata(&AddIfBelow { delta: 0, limit: 0 }, 1, &meta));
        assert!(counter.is_idempotent(&AddIfBelow { delta: 0, limit: 0 }, 1));
    }

    #[test]
    fn expected_version_variants_are_distinct() {
        assert_ne!(ExpectedVersion::Any, ExpectedVersion::Empty);
        assert_ne!(ExpectedVersion::Any, ExpectedVersion::Exact(0));
        assert_ne!(ExpectedVersion::Empty, ExpectedVersion::Exact(0));
        assert_eq!(ExpectedVersion::Exact(2), ExpectedVersion::Exact(2));

        let copy = ExpectedVersion::Exact(1);
        let moved = copy;
        assert_eq!(copy, moved);
    }

    #[test]
    fn stored_event_and_append_result_expose_domain_fields() {
        let stored = StoredEvent {
            global_position: 7,
            event_id: uuid::Uuid::now_v7(),
            stream_id: "counter-1".into(),
            stream_version: 2,
            category: "counter".into(),
            event_type: "CounterAdded".into(),
            payload: vec![1, 2, 3],
            metadata: EventMetadata::default(),
            recorded_at: jiff::Timestamp::UNIX_EPOCH,
        };
        assert_eq!(stored.payload, vec![1, 2, 3]);
        assert_eq!(stored.stream_version, 2);

        let result = AppendResult {
            new_version: 3,
            last_global_position: 9,
        };
        assert_eq!(
            result,
            AppendResult {
                new_version: 3,
                last_global_position: 9,
            }
        );
    }
}
