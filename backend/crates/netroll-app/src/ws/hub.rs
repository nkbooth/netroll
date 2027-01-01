// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! In-process per-session broadcast fan-out — deliberately in-memory, since a
//! mutation and the WS task that must see it share a node today;
//! `SessionHub::publish` is the one seam a Valkey round-trip swaps in later.
//! A writer publishes STRICTLY POST-COMMIT. Notify-only: Postgres remains the
//! sole ordering authority, and a missed broadcast recovers from the durable log.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use netroll_domain::event::SessionEvent;
use netroll_domain::fold::{SessionState, roster_view};
use netroll_domain::next_station::next_station;
use tokio::sync::broadcast;
use uuid::Uuid;

/// A published event paired with the instant it was published — the commit
/// instant for the real-time SLO. `publish` runs STRICTLY
/// POST-COMMIT, so `published_at` marks server-commit; the WS task measures the
/// elapsed to its `event`-frame send, yielding the commit→WS-send propagation
/// latency (excludes device render). The `Arc` keeps per-subscriber fan-out
/// clones cheap.
#[derive(Clone)]
pub struct LiveEvent {
    /// The appended event to stream.
    pub event: Arc<SessionEvent>,
    /// The commit/publish instant, for the commit→WS-send SLO measurement.
    pub published_at: Instant,
}

/// An ephemeral soft-lock state change fanned out to OTHER operator consoles
/// A NON-event advisory signal, never folded into
/// `SessionState`, never persisted, never on the public wire. `holder_callsign`
/// / `expires_at_millis` are `None` on release (the entry is now free).
#[derive(Clone)]
pub struct LockDelta {
    /// The entry whose lock changed.
    pub check_in_id: Uuid,
    /// The holder's callsign while held; `None` on release.
    pub holder_callsign: Option<String>,
    /// The lease expiry, epoch millis, while held; `None` on release.
    pub expires_at_millis: Option<u64>,
}

/// The answer to "who is next" as it stood at one commit, fanned out to both
/// sockets after that commit's events. Derived, never persisted and never
/// folded: a missed one is replaced by the next commit's or a reconnect's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextDelta {
    /// The last `seq` of the commit this was computed at. Not an event seq: a
    /// client keeps the delta with the highest one, so a stale delta from an
    /// interleaved commit is dropped.
    pub seq: u64,
    /// The check-in net control calls next, if any.
    pub next: Option<Uuid>,
    /// Whether the round is complete. The owner frame carries it.
    pub round_complete: bool,
    /// The roster's view order at `seq`. The public frame carries it, because
    /// the public stream holds no outcomes and cannot sink a worked station.
    pub view_order: Vec<Uuid>,
}

impl NextDelta {
    /// The delta for a session folded up to, and no further than, the seq it
    /// answers for.
    pub fn at(state: &SessionState) -> Self {
        let next = next_station(state);
        NextDelta {
            seq: state.last_seq,
            next: next.check_in_id(),
            round_complete: next.round_complete(),
            view_order: roster_view(state).iter().map(|e| e.check_in_id).collect(),
        }
    }
}

/// A message fanned out over a session's broadcast channel: an
/// appended event delta, an ephemeral lock delta, or the next station after a
/// commit. Widening the payload to this enum lets the ONE per-session fan-out
/// carry the seq-ordered event stream and the non-event signals beside it — the
/// WS owner task forwards all three (as distinct frame types), the public task
/// forwards events and next deltas.
#[derive(Clone)]
pub enum HubMessage {
    /// A durable, seq-ordered appended event.
    Event(LiveEvent),
    /// An ephemeral, seq-less soft-lock advisory delta (owner consoles only).
    Lock(LockDelta),
    /// The next station after one commit, published once after its events.
    Next(Arc<NextDelta>),
}

/// Per-session broadcast ring capacity. Overflow makes a slow receiver observe
/// `RecvError::Lagged`, which the connection handler recovers from by
/// re-reading Postgres — so this bounds memory without costing
/// correctness. Tuned conservatively for the expected scale (~a few hundred
/// concurrent connections); revisit if that grows.
const WS_BROADCAST_CAPACITY: usize = 256;

/// In-process registry of per-session broadcast channels.
///
/// Held in `LiveState` as an `Arc<SessionHub>`. The `std::sync::Mutex` is only
/// ever held for the momentary get-or-create / send — never across an `.await`
/// — so a synchronous std mutex (not a tokio mutex) is correct here.
pub struct SessionHub {
    channels: Channels,
}

/// The session → sender map, shared with every [`SessionSubscription`] so the
/// last one to leave a session can remove its entry.
type Channels = Arc<Mutex<HashMap<Uuid, broadcast::Sender<HubMessage>>>>;

/// One socket's subscription to a session's channel. Dropping it removes the
/// session's entry once no receiver remains, so a hub that has served many
/// sessions holds entries only for the ones still watched.
pub struct SessionSubscription {
    // `None` only inside `drop`, which must let go of the receiver before it
    // counts the ones left.
    receiver: Option<broadcast::Receiver<HubMessage>>,
    session_id: Uuid,
    channels: Channels,
}

impl SessionSubscription {
    /// Waits for the next message, exactly as [`broadcast::Receiver::recv`].
    pub async fn recv(&mut self) -> Result<HubMessage, broadcast::error::RecvError> {
        self.live_receiver().recv().await
    }

    /// Takes the next message if one is queued, exactly as
    /// [`broadcast::Receiver::try_recv`].
    pub fn try_recv(&mut self) -> Result<HubMessage, broadcast::error::TryRecvError> {
        self.live_receiver().try_recv()
    }

    fn live_receiver(&mut self) -> &mut broadcast::Receiver<HubMessage> {
        self.receiver
            .as_mut()
            .expect("the receiver is taken only by drop")
    }
}

impl Drop for SessionSubscription {
    fn drop(&mut self) {
        // Counted and removed under the one lock `subscribe` takes, so a socket
        // subscribing meanwhile either keeps this entry or recreates it; never
        // holds a receiver on a sender the map has forgotten.
        let mut channels = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.receiver.take());
        if channels
            .get(&self.session_id)
            .is_some_and(|sender| sender.receiver_count() == 0)
        {
            channels.remove(&self.session_id);
        }
    }
}

impl SessionHub {
    /// Creates an empty hub with no session channels.
    pub fn new() -> Self {
        Self {
            channels: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Subscribes to a session's live event stream, creating the channel on
    /// first subscribe. Every event published for `session_id` after this call
    /// returns is delivered to the returned subscription (until it lags past
    /// the ring or is dropped).
    pub fn subscribe(&self, session_id: Uuid) -> SessionSubscription {
        let mut channels = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        let sender = channels
            .entry(session_id)
            .or_insert_with(|| broadcast::channel(WS_BROADCAST_CAPACITY).0);
        SessionSubscription {
            receiver: Some(sender.subscribe()),
            session_id,
            channels: self.channels.clone(),
        }
    }

    /// Publishes an event to a session's live subscribers, stamping the publish
    /// instant on the envelope for the commit→WS-send SLO measurement. A
    /// no-op when the session has no channel/receivers (a `SendError` is
    /// expected and ignored — a fresh connect reads the event from Postgres).
    /// MUST be called only after the persisting transaction has committed,
    /// so `published_at` is a faithful server-commit instant.
    pub fn publish(&self, session_id: Uuid, event: &SessionEvent) {
        let channels = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sender) = channels.get(&session_id) {
            // A `SendError` means zero live receivers — expected and ignored; a
            // fresh connect reads the event from Postgres instead.
            let _ = sender.send(HubMessage::Event(LiveEvent {
                event: Arc::new(event.clone()),
                published_at: Instant::now(),
            }));
        }
    }

    /// Publishes the next station after a commit, once its events have gone
    /// out. A no-op when the session has no channel: a fresh connect reads
    /// `next` from its snapshot.
    pub fn publish_next(&self, session_id: Uuid, delta: NextDelta) {
        let channels = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sender) = channels.get(&session_id) {
            let _ = sender.send(HubMessage::Next(Arc::new(delta)));
        }
    }

    /// Publishes an ephemeral soft-lock delta to a session's live subscribers
    /// A no-op when the session has no channel/receivers — an
    /// advisory signal, so a miss is harmless (unlike an event, there is nothing
    /// to recover from Postgres; a lock is never persisted). Owner WS tasks
    /// forward it as a `lock` frame; the public WS task drops it.
    pub fn publish_lock(&self, session_id: Uuid, delta: LockDelta) {
        let channels = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sender) = channels.get(&session_id) {
            let _ = sender.send(HubMessage::Lock(delta));
        }
    }
}

impl Default for SessionHub {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netroll_domain::event::SessionEventBody;

    fn started_event(seq: u64) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(100)),
            at: 1_700_000_000_000,
            body: SessionEventBody::SessionStarted {
                ncs_callsign: None,
                definition_id: Uuid::from_u128(7),
                definition_version: 3,
            },
        }
    }

    /// Unwraps a `HubMessage::Event`, panicking on a `Lock` — the test helper
    /// for the event-stream assertions.
    fn expect_event(message: HubMessage) -> LiveEvent {
        match message {
            HubMessage::Event(live) => live,
            HubMessage::Lock(_) | HubMessage::Next(_) => {
                panic!("expected an event, got a lock or next delta")
            }
        }
    }

    #[tokio::test]
    async fn publish_reaches_a_subscriber_in_order() {
        let hub = SessionHub::new();
        let session = Uuid::from_u128(1);
        let mut rx = hub.subscribe(session);

        hub.publish(session, &started_event(1));

        let received = expect_event(rx.recv().await.expect("subscriber receives the event"));
        assert_eq!(received.event.seq, 1);
    }

    #[tokio::test]
    async fn publish_lock_reaches_a_subscriber_as_a_lock_message() {
        let hub = SessionHub::new();
        let session = Uuid::from_u128(1);
        let mut rx = hub.subscribe(session);

        hub.publish_lock(
            session,
            LockDelta {
                check_in_id: Uuid::from_u128(42),
                holder_callsign: Some("W1AW".to_owned()),
                expires_at_millis: Some(1_700_000_015_000),
            },
        );

        match rx.recv().await.expect("subscriber receives the lock") {
            HubMessage::Lock(delta) => {
                assert_eq!(delta.check_in_id, Uuid::from_u128(42));
                assert_eq!(delta.holder_callsign.as_deref(), Some("W1AW"));
            }
            HubMessage::Event(_) | HubMessage::Next(_) => panic!("expected a lock delta"),
        }
    }

    #[tokio::test]
    async fn publish_with_no_subscribers_is_a_no_op() {
        let hub = SessionHub::new();
        // No subscribe: publish must not panic and simply drops the event.
        hub.publish(Uuid::from_u128(2), &started_event(1));
    }

    #[tokio::test]
    async fn two_subscribers_of_one_session_both_receive() {
        let hub = SessionHub::new();
        let session = Uuid::from_u128(3);
        let mut rx_a = hub.subscribe(session);
        let mut rx_b = hub.subscribe(session);

        hub.publish(session, &started_event(5));

        assert_eq!(
            expect_event(rx_a.recv().await.expect("a receives"))
                .event
                .seq,
            5
        );
        assert_eq!(
            expect_event(rx_b.recv().await.expect("b receives"))
                .event
                .seq,
            5
        );
    }

    fn holds_channel(hub: &SessionHub, session: Uuid) -> bool {
        hub.channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&session)
    }

    /// Panics on another thread while holding `mutex`, leaving it poisoned.
    fn poison<T: Send>(mutex: &Mutex<T>) {
        let _ = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _held = mutex.lock();
                    panic!("poisoning the mutex on purpose");
                })
                .join()
        });
        assert!(mutex.is_poisoned(), "arranged: the mutex is poisoned");
    }

    #[tokio::test]
    async fn dropping_the_last_subscription_removes_the_sessions_channel() {
        let hub = SessionHub::new();
        let session = Uuid::from_u128(20);
        let subscription = hub.subscribe(session);
        assert!(
            holds_channel(&hub, session),
            "arranged: subscribing made one"
        );

        drop(subscription);

        assert!(
            !holds_channel(&hub, session),
            "the last receiver leaving removes the session's entry"
        );
    }

    #[tokio::test]
    async fn dropping_one_of_two_subscriptions_keeps_the_channel_delivering() {
        let hub = SessionHub::new();
        let session = Uuid::from_u128(21);
        let leaving = hub.subscribe(session);
        let mut staying = hub.subscribe(session);

        drop(leaving);

        assert!(
            holds_channel(&hub, session),
            "a receiver remains, so the entry stays"
        );
        hub.publish(session, &started_event(4));
        let received = expect_event(staying.try_recv().expect("the remaining receiver is fed"));
        assert_eq!(received.event.seq, 4);
    }

    #[tokio::test]
    async fn a_subscribe_after_the_last_one_left_gets_a_delivering_channel() {
        let hub = SessionHub::new();
        let session = Uuid::from_u128(22);
        drop(hub.subscribe(session));

        let mut returning = hub.subscribe(session);
        hub.publish(session, &started_event(9));

        let received = expect_event(returning.try_recv().expect("the new receiver is fed"));
        assert_eq!(received.event.seq, 9);
    }

    #[test]
    fn a_subscribe_racing_the_last_drop_is_never_left_without_its_channel() {
        let hub = SessionHub::new();
        let session = Uuid::from_u128(24);
        std::thread::scope(|scope| {
            let churn = scope.spawn(|| {
                for _ in 0..50_000 {
                    drop(hub.subscribe(session));
                }
            });
            let mut orphaned = 0_u32;
            while !churn.is_finished() {
                let mut subscription = hub.subscribe(session);
                hub.publish(session, &started_event(1));
                if subscription.try_recv().is_err() {
                    orphaned += 1;
                }
            }
            assert_eq!(
                orphaned, 0,
                "a live subscription always receives what is published after it subscribed"
            );
        });
    }

    #[tokio::test]
    async fn a_poisoned_hub_still_subscribes_publishes_and_delivers() {
        let hub = SessionHub::new();
        let session = Uuid::from_u128(23);
        poison(&hub.channels);

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut subscription = hub.subscribe(session);
            hub.publish(session, &started_event(1));
            hub.publish_lock(
                session,
                LockDelta {
                    check_in_id: Uuid::from_u128(42),
                    holder_callsign: None,
                    expires_at_millis: None,
                },
            );
            hub.publish_next(
                session,
                NextDelta {
                    seq: 1,
                    next: None,
                    round_complete: false,
                    view_order: Vec::new(),
                },
            );
            let first = subscription.try_recv().ok().map(expect_event);
            let second = subscription.try_recv().ok();
            let third = subscription.try_recv().ok();
            (
                first.map(|live| live.event.seq),
                matches!(second, Some(HubMessage::Lock(_))),
                matches!(third, Some(HubMessage::Next(_))),
            )
        }));

        assert!(
            outcome.is_ok(),
            "one panic under the hub's lock must not stop every later subscribe and publish"
        );
        assert_eq!(outcome.ok(), Some((Some(1), true, true)));
        assert!(
            !holds_channel(&hub, session),
            "the subscription's drop still reaps under a poisoned lock"
        );
    }

    #[tokio::test]
    async fn distinct_sessions_are_isolated() {
        let hub = SessionHub::new();
        let session_a = Uuid::from_u128(10);
        let session_b = Uuid::from_u128(11);
        let mut rx_a = hub.subscribe(session_a);
        let _rx_b = hub.subscribe(session_b);

        hub.publish(session_b, &started_event(1));

        // A's receiver must see nothing — the B publish is isolated to B.
        assert!(
            rx_a.try_recv().is_err(),
            "a session's subscriber never observes another session's events"
        );
    }
}
