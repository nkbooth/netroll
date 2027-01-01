// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The ephemeral per-session presence registry.
//!
//! Fed by every open console for its own account, never persisted and never on the
//! wire; only the durable transitions it drives reach the log. The authority is the
//! control status stored on the session.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use uuid::Uuid;

/// In-memory registry of each account's last heartbeat and open sockets, per session.
///
/// Held in `LiveState` as an `Arc<SessionPresence>`. The `std::sync::Mutex` is
/// only ever held for the momentary record/read/drop — never across an `.await`
/// — so a synchronous std mutex (not a tokio mutex) is correct, exactly as in
/// [`super::hub::SessionHub`] / [`super::locks::SessionLocks`].
pub struct SessionPresence {
    heartbeats: Mutex<Sessions>,
}

// `session_id → (account_id → presence)`.
type Sessions = HashMap<Uuid, HashMap<Uuid, Presence>>;

// The count sits under the same lock as the beat, so a sweep never reads an account
// between one of its sockets ending and the beat being kept or dropped.
#[derive(Default)]
struct Presence {
    last_beat_millis: u64,
    open_sockets: usize,
}

impl SessionPresence {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self {
            heartbeats: Mutex::new(HashMap::new()),
        }
    }

    /// Records that `account_id` opened a socket on `session_id`, which is also a
    /// beat at `now_millis`. Each arrival is owed one [`Self::depart`].
    pub fn arrive(&self, session_id: Uuid, account_id: Uuid, now_millis: u64) {
        let mut sessions = self.sessions();
        let presence = presence_of(&mut sessions, session_id, account_id);
        presence.open_sockets += 1;
        presence.last_beat_millis = now_millis;
    }

    /// Records that one of `account_id`'s sockets on `session_id` ended. The last to
    /// end takes the account's presence with it, so the monitor sees no stale
    /// heartbeat. Until then the last beat stands as it was: one socket ending says
    /// nothing of whether the others are alive.
    pub fn depart(&self, session_id: Uuid, account_id: Uuid) {
        let mut sessions = self.sessions();
        let presence = presence_of(&mut sessions, session_id, account_id);
        presence.open_sockets = presence.open_sockets.saturating_sub(1);
        if presence.open_sockets == 0 {
            forget(&mut sessions, session_id, account_id);
        }
    }

    /// Records (or renews) `account_id`'s presence in `session_id` at
    /// `now_millis`: it was seen, which says nothing of how many sockets it has
    /// open. Last-write-wins: a fresh beat overwrites the prior instant.
    pub fn heartbeat(&self, session_id: Uuid, account_id: Uuid, now_millis: u64) {
        presence_of(&mut self.sessions(), session_id, account_id).last_beat_millis = now_millis;
    }

    /// The last-heartbeat instant (epoch millis) recorded for `account_id` in
    /// `session_id`, or `None` if none is recorded (never connected, or dropped).
    /// The presence monitor compares `now - last_seen` against the stall
    /// threshold; a `None` active NCS is treated as "no presence" → stallable.
    pub fn last_seen(&self, session_id: Uuid, account_id: Uuid) -> Option<u64> {
        self.sessions()
            .get(&session_id)
            .and_then(|accounts| accounts.get(&account_id))
            .map(|presence| presence.last_beat_millis)
    }

    /// Forgets `account_id`'s presence in `session_id` and its open sockets, however
    /// many. A socket that ends uses [`Self::depart`] instead. Idempotent: an absent
    /// entry is a no-op.
    pub fn clear(&self, session_id: Uuid, account_id: Uuid) {
        forget(&mut self.sessions(), session_id, account_id);
    }

    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.heartbeats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn presence_of(sessions: &mut Sessions, session_id: Uuid, account_id: Uuid) -> &mut Presence {
    sessions
        .entry(session_id)
        .or_default()
        .entry(account_id)
        .or_default()
}

fn forget(sessions: &mut Sessions, session_id: Uuid, account_id: Uuid) {
    if let Some(accounts) = sessions.get_mut(&session_id) {
        accounts.remove(&account_id);
        if accounts.is_empty() {
            sessions.remove(&session_id);
        }
    }
}

impl Default for SessionPresence {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> (Uuid, Uuid, Uuid) {
        (
            Uuid::from_u128(1),  // session
            Uuid::from_u128(10), // account A (the active NCS)
            Uuid::from_u128(11), // account B
        )
    }

    fn poisoned() -> SessionPresence {
        let presence = SessionPresence::new();
        let _ = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _held = presence.heartbeats.lock();
                    panic!("poisoning the mutex on purpose");
                })
                .join()
        });
        assert!(
            presence.heartbeats.is_poisoned(),
            "arranged: the mutex is poisoned"
        );
        presence
    }

    #[test]
    fn heartbeat_records_the_instant_and_last_seen_reads_it_back() {
        let (s, a, _b) = ids();
        let presence = SessionPresence::new();
        presence.heartbeat(s, a, 1_000);
        assert_eq!(presence.last_seen(s, a), Some(1_000));
    }

    #[test]
    fn a_later_heartbeat_renews_last_seen_last_write_wins() {
        let (s, a, _b) = ids();
        let presence = SessionPresence::new();
        presence.heartbeat(s, a, 1_000);
        presence.heartbeat(s, a, 90_000);
        assert_eq!(presence.last_seen(s, a), Some(90_000));
    }

    #[test]
    fn last_seen_is_none_for_an_account_that_never_beat() {
        let (s, a, b) = ids();
        let presence = SessionPresence::new();
        presence.heartbeat(s, a, 1_000);
        // B never beat in this session → no presence (stallable if B were active).
        assert_eq!(presence.last_seen(s, b), None);
    }

    #[test]
    fn a_poisoned_presence_registry_still_beats_reads_and_clears() {
        let (s, a, _b) = ids();
        let presence = poisoned();

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            presence.heartbeat(s, a, 1_000);
            let seen = presence.last_seen(s, a);
            presence.clear(s, a);
            (seen, presence.last_seen(s, a))
        }));

        assert!(
            outcome.is_ok(),
            "one panic under the presence lock must not stop the stall monitor for every net"
        );
        assert_eq!(outcome.ok(), Some((Some(1_000), None)));
    }

    #[test]
    fn drop_clears_presence_and_is_idempotent() {
        let (s, a, _b) = ids();
        let presence = SessionPresence::new();
        presence.heartbeat(s, a, 1_000);
        presence.clear(s, a);
        assert_eq!(presence.last_seen(s, a), None);
        // Dropping again is a harmless no-op.
        presence.clear(s, a);
        assert_eq!(presence.last_seen(s, a), None);
    }

    #[test]
    fn presence_is_scoped_per_session() {
        let a = Uuid::from_u128(10);
        let s1 = Uuid::from_u128(1);
        let s2 = Uuid::from_u128(2);
        let presence = SessionPresence::new();
        presence.heartbeat(s1, a, 1_000);
        // The same account in a DIFFERENT session has independent presence.
        assert_eq!(presence.last_seen(s2, a), None);
        assert_eq!(presence.last_seen(s1, a), Some(1_000));
    }

    #[test]
    fn an_arrival_is_a_beat() {
        let (s, a, _b) = ids();
        let presence = SessionPresence::new();
        presence.heartbeat(s, a, 1_000);
        presence.arrive(s, a, 2_000);
        assert_eq!(presence.last_seen(s, a), Some(2_000));
    }

    #[test]
    fn an_account_is_present_until_its_last_socket_departs() {
        let (s, a, _b) = ids();
        let presence = SessionPresence::new();
        presence.arrive(s, a, 1_000);
        presence.arrive(s, a, 2_000);
        // A beat is not an arrival, and it does not restart the count.
        presence.heartbeat(s, a, 3_000);

        presence.depart(s, a);
        assert_eq!(presence.last_seen(s, a), Some(3_000), "not refreshed");

        presence.depart(s, a);
        assert_eq!(presence.last_seen(s, a), None);
    }

    #[test]
    fn a_beat_from_an_account_with_no_socket_does_not_count_as_one() {
        let (s, a, _b) = ids();
        let presence = SessionPresence::new();
        presence.heartbeat(s, a, 1_000);
        presence.arrive(s, a, 2_000);
        presence.depart(s, a);
        assert_eq!(presence.last_seen(s, a), None);
    }

    #[test]
    fn a_departure_with_no_socket_open_is_not_owed_by_the_next_one() {
        let (s, a, _b) = ids();
        let presence = SessionPresence::new();
        presence.depart(s, a);
        presence.heartbeat(s, a, 500);
        presence.depart(s, a);
        assert_eq!(presence.last_seen(s, a), None);

        presence.arrive(s, a, 1_000);
        presence.arrive(s, a, 1_000);
        presence.depart(s, a);
        assert_eq!(presence.last_seen(s, a), Some(1_000));
        presence.depart(s, a);
        assert_eq!(presence.last_seen(s, a), None);
    }

    #[test]
    fn sockets_are_counted_per_account_and_per_session() {
        let (s, a, b) = ids();
        let elsewhere = Uuid::from_u128(2);
        let presence = SessionPresence::new();
        presence.arrive(s, a, 1_000);
        presence.arrive(s, b, 2_000);
        presence.arrive(elsewhere, a, 3_000);

        presence.depart(s, a);

        assert_eq!(presence.last_seen(s, a), None);
        assert_eq!(presence.last_seen(s, b), Some(2_000));
        assert_eq!(presence.last_seen(elsewhere, a), Some(3_000));
    }

    #[test]
    fn a_session_nobody_has_open_keeps_no_entry() {
        let (s, a, b) = ids();
        let presence = SessionPresence::new();
        presence.arrive(s, a, 1_000);
        presence.arrive(s, b, 1_000);
        presence.depart(s, a);
        presence.depart(s, b);
        assert!(presence.heartbeats.lock().unwrap().is_empty());
    }

    #[test]
    fn a_poisoned_presence_registry_still_counts_sockets() {
        let (s, a, _b) = ids();
        let presence = poisoned();

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            presence.arrive(s, a, 1_000);
            let seen = presence.last_seen(s, a);
            presence.depart(s, a);
            (seen, presence.last_seen(s, a))
        }));

        assert_eq!(outcome.ok(), Some((Some(1_000), None)));
    }
}
