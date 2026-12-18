// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2024-2026 Breakdown RS Contributors
// Co-authored-by: deepseek-v4.1-flash (opencode-go)

//! Compatibility bridge between the framework-free `core::es` port and
//! `kameo_es`.
//!
//! Aggregates migrate to `breakdown_core::es::{Aggregate, HandleCommand}` one
//! batch at a time (ADR-044, Wave 2). Until the SierraDB/`kameo_es` stack is
//! removed, this module lets the existing `kameo_es` command adapters drive a
//! migrated aggregate through [`KameoEntityBridge`].

use std::fmt;
use std::str::FromStr;

use breakdown_core::es::{Aggregate, CommandName as CoreCommandName, DomainEvent, HandleCommand};
use breakdown_core::shared::EventMetadata;
use kameo_es::{Apply, Command, Context, Entity, EventType, Metadata};
use serde::{Deserialize, Serialize};

/// Adapts a framework-free [`Aggregate`] to the `kameo_es` entity traits.
///
/// The bridge tracks the canonical 1-based domain version as the number of
/// events passed through [`Apply::apply`] (`0` for an empty stream, `N` after
/// `N` applied events), which is the `version` handed to
/// [`breakdown_core::es::HandleCommand`]. `kameo_es`'s `Context` does not
/// expose the stream version itself, but the framework applies every persisted
/// event through `Apply` before invoking a command, so the count stays in sync
/// with the stream.
///
/// The second field is private: constructs start at version `0` through
/// [`Default`].
#[derive(Debug, Default, Clone)]
pub struct KameoEntityBridge<A>(pub A, u64);

/// `kameo_es` event wrapper required by `kameo_es::Entity`.
///
/// The `kameo_es::EventType` trait cannot be implemented for a core event type
/// from this crate (orphan rule), and core events must not depend on
/// `kameo_es`. The wrapper is serde-transparent so persisted payloads stay
/// byte-identical.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KameoEventBridge<E>(pub E);

impl<E: DomainEvent> EventType for KameoEventBridge<E> {
    fn event_type(&self) -> &'static str {
        self.0.event_type()
    }
}

/// `kameo_es` command wrapper required by `kameo_es::Command<C>`.
///
/// Mirrors [`KameoEventBridge`]: core commands implement the core
/// `CommandName` trait and must not implement the framework's.
#[derive(Debug, Clone)]
pub struct KameoCommandBridge<C>(pub C);

impl<C: CoreCommandName> kameo_es::CommandName for KameoCommandBridge<C> {
    fn command_name() -> &'static str {
        C::command_name()
    }
}

impl<A> Entity for KameoEntityBridge<A>
where
    A: Aggregate,
    A::Id: FromStr + fmt::Display + Send + Sync,
    A::Event: Clone,
{
    type ID = A::Id;
    type Event = KameoEventBridge<A::Event>;
    type Metadata = EventMetadata;

    fn category() -> &'static str {
        A::category()
    }
}

impl<A> Apply for KameoEntityBridge<A>
where
    A: Aggregate,
    A::Id: FromStr + fmt::Display + Send + Sync,
    A::Event: Clone,
{
    fn apply(&mut self, event: Self::Event, metadata: Metadata<Self::Metadata>) {
        let KameoEventBridge(event) = event;
        let meta = metadata.data.unwrap_or_default();
        self.0.apply(&event, &meta);
        self.1 += 1;
    }
}

impl<A, C> Command<KameoCommandBridge<C>> for KameoEntityBridge<A>
where
    A: Aggregate + HandleCommand<C>,
    C: CoreCommandName,
    A::Id: FromStr + fmt::Display + Send + Sync,
    A::Event: Clone,
    <A as HandleCommand<C>>::Error: fmt::Debug,
{
    type Error = <A as HandleCommand<C>>::Error;

    fn handle(
        &self,
        cmd: KameoCommandBridge<C>,
        ctx: Context<'_, Self>,
    ) -> Result<Vec<Self::Event>, Self::Error> {
        let default_metadata = EventMetadata::default();
        let metadata = ctx.metadata.data.as_ref().unwrap_or(&default_metadata);
        self.0
            .handle_with_metadata(cmd.0, self.1, metadata)
            .map(|events| events.into_iter().map(KameoEventBridge).collect::<Vec<_>>())
    }

    fn is_idempotent(&self, cmd: &KameoCommandBridge<C>, ctx: Context<'_, Self>) -> bool {
        let default_metadata = EventMetadata::default();
        let metadata = ctx.metadata.data.as_ref().unwrap_or(&default_metadata);
        ctx.should_skip() || self.0.is_idempotent_with_metadata(&cmd.0, self.1, metadata)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Instant;

    use breakdown_core::es::CommandName as CoreCommandName;
    use breakdown_core::shared::UserId;
    use jiff::Timestamp;
    use serde::{Deserialize, Serialize};

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    enum CounterEvent {
        Added { delta: i64 },
    }

    impl DomainEvent for CounterEvent {
        fn event_type(&self) -> &'static str {
            "CounterAdded"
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

    #[derive(Debug)]
    struct Add {
        delta: i64,
    }

    impl CoreCommandName for Add {
        fn command_name() -> &'static str {
            "add"
        }
    }

    impl HandleCommand<Add> for Counter {
        type Error = &'static str;

        fn handle(&self, cmd: Add, _version: u64) -> Result<Vec<CounterEvent>, Self::Error> {
            if cmd.delta == 0 {
                return Err("zero delta");
            }
            Ok(vec![CounterEvent::Added { delta: cmd.delta }])
        }

        fn is_idempotent(&self, _cmd: &Add, _version: u64) -> bool {
            self.total > 10
        }
    }

    #[derive(Debug)]
    struct RecordVersion;

    impl CoreCommandName for RecordVersion {
        fn command_name() -> &'static str {
            "record_version"
        }
    }

    impl HandleCommand<RecordVersion> for Counter {
        type Error = &'static str;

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

    #[derive(Debug)]
    struct SkipAtVersion {
        expected_version: u64,
    }

    impl CoreCommandName for SkipAtVersion {
        fn command_name() -> &'static str {
            "skip_at_version"
        }
    }

    impl HandleCommand<SkipAtVersion> for Counter {
        type Error = &'static str;

        fn handle(
            &self,
            _cmd: SkipAtVersion,
            _version: u64,
        ) -> Result<Vec<CounterEvent>, Self::Error> {
            Ok(Vec::new())
        }

        fn is_idempotent(&self, cmd: &SkipAtVersion, version: u64) -> bool {
            version == cmd.expected_version
        }
    }

    #[derive(Debug)]
    struct ActorGated;

    impl CoreCommandName for ActorGated {
        fn command_name() -> &'static str {
            "actor_gated"
        }
    }

    impl HandleCommand<ActorGated> for Counter {
        type Error = &'static str;

        fn handle(
            &self,
            _cmd: ActorGated,
            _version: u64,
        ) -> Result<Vec<CounterEvent>, Self::Error> {
            Err("missing actor")
        }

        fn handle_with_metadata(
            &self,
            _cmd: ActorGated,
            _version: u64,
            metadata: &EventMetadata,
        ) -> Result<Vec<CounterEvent>, Self::Error> {
            if metadata.actor.is_some() {
                Ok(vec![CounterEvent::Added { delta: 1 }])
            } else {
                Err("missing actor")
            }
        }
    }

    fn with_metadata_context<R>(
        data: Option<EventMetadata>,
        f: impl FnOnce(Context<'_, KameoEntityBridge<Counter>>) -> R,
    ) -> R {
        let metadata = Metadata {
            causation_command: None,
            causation_event: None,
            data,
        };
        let causation_tracking = HashMap::new();
        let ctx = Context {
            metadata: &metadata,
            causation_tracking: &causation_tracking,
            time: Timestamp::UNIX_EPOCH,
            executed_at: Instant::now(),
        };
        f(ctx)
    }

    fn with_context<R>(f: impl FnOnce(Context<'_, KameoEntityBridge<Counter>>) -> R) -> R {
        with_metadata_context(None, f)
    }

    #[test]
    fn entity_reports_core_category() {
        assert_eq!(KameoEntityBridge::<Counter>::category(), "counter");
    }

    #[test]
    fn apply_delegates_to_core_aggregate() {
        let mut bridge = KameoEntityBridge::<Counter>::default();
        Apply::apply(
            &mut bridge,
            KameoEventBridge(CounterEvent::Added { delta: 4 }),
            Metadata::default(),
        );
        assert_eq!(bridge.0.total, 4);
    }

    #[test]
    fn command_delegates_to_core_handle_command() {
        let bridge = KameoEntityBridge::<Counter>::default();

        with_context(|ctx| {
            let events = Command::handle(&bridge, KameoCommandBridge(Add { delta: 3 }), ctx)
                .expect("succeeds");
            assert_eq!(
                events,
                vec![KameoEventBridge(CounterEvent::Added { delta: 3 })]
            );
        });

        with_context(|ctx| {
            let err = Command::handle(&bridge, KameoCommandBridge(Add { delta: 0 }), ctx)
                .expect_err("rejected");
            assert_eq!(err, "zero delta");
        });
    }

    #[test]
    fn apply_tracks_domain_version_for_handle_and_idempotency() {
        let mut bridge = KameoEntityBridge::<Counter>::default();
        Apply::apply(
            &mut bridge,
            KameoEventBridge(CounterEvent::Added { delta: 1 }),
            Metadata::default(),
        );
        Apply::apply(
            &mut bridge,
            KameoEventBridge(CounterEvent::Added { delta: 2 }),
            Metadata::default(),
        );
        assert_eq!(bridge.0.total, 3);
        assert_eq!(bridge.1, 2);

        with_context(|ctx| {
            let events =
                Command::handle(&bridge, KameoCommandBridge(RecordVersion), ctx).expect("succeeds");
            assert_eq!(
                events,
                vec![KameoEventBridge(CounterEvent::Added { delta: 2 })]
            );
        });

        with_context(|ctx| {
            assert!(Command::is_idempotent(
                &bridge,
                &KameoCommandBridge(SkipAtVersion {
                    expected_version: 2,
                }),
                ctx,
            ));
            assert!(!Command::is_idempotent(
                &bridge,
                &KameoCommandBridge(SkipAtVersion {
                    expected_version: 1,
                }),
                ctx,
            ));
        });
    }

    #[test]
    fn handle_forwards_trusted_command_metadata() {
        let bridge = KameoEntityBridge::<Counter>::default();
        let metadata = EventMetadata {
            actor: Some(UserId::from_sub("user-1")),
            ..EventMetadata::default()
        };

        with_metadata_context(Some(metadata), |ctx| {
            let events =
                Command::handle(&bridge, KameoCommandBridge(ActorGated), ctx).expect("succeeds");
            assert_eq!(
                events,
                vec![KameoEventBridge(CounterEvent::Added { delta: 1 })]
            );
        });

        with_context(|ctx| {
            let err = Command::handle(&bridge, KameoCommandBridge(ActorGated), ctx)
                .expect_err("rejected");
            assert_eq!(err, "missing actor");
        });
    }

    #[test]
    fn is_idempotent_delegates_to_core_hook() {
        let low = KameoEntityBridge(Counter { total: 1 }, 0);
        with_context(|ctx| {
            assert!(!Command::is_idempotent(
                &low,
                &KameoCommandBridge(Add { delta: 1 }),
                ctx
            ));
        });

        let high = KameoEntityBridge(Counter { total: 11 }, 0);
        with_context(|ctx| {
            assert!(Command::is_idempotent(
                &high,
                &KameoCommandBridge(Add { delta: 1 }),
                ctx
            ));
        });
    }
}
