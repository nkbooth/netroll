// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The cap on live WebSocket connections, shared by the owner and the public
//! upgrade: one instance-wide count, a quarter of it reserved for owner
//! sockets, and one count per client key.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::http::problem::ApiError;

/// Live sockets the whole instance holds at once. Well past the ~750
/// concurrent sockets the architecture sizes a whole instance at, at its
/// extreme, so only abuse or a leak reaches it.
pub const MAX_LIVE_SOCKETS: usize = 2048;

/// Live sockets one client key holds at once. Room for a club hall or a
/// carrier-grade NAT with many listeners behind one IPv4 address.
pub const MAX_LIVE_SOCKETS_PER_CLIENT: usize = 64;

/// The share of the instance-wide limit only owner sockets may use: one part
/// in this many. Anonymous sockets stop short of it, so a flood of public
/// viewers cannot lock net control out of its own console.
pub const OWNER_RESERVE_DIVISOR: usize = 4;

/// Counts live sockets against both limits. Held in `LiveState` as an `Arc`.
pub struct SocketCap {
    global: Arc<Semaphore>,
    global_limit: usize,
    per_client: Arc<Mutex<HashMap<String, usize>>>,
    per_client_limit: usize,
}

impl SocketCap {
    /// A cap admitting `global` sockets in all and `per_client` per client key.
    pub fn new(global: usize, per_client: usize) -> Self {
        Self {
            global: Arc::new(Semaphore::new(global)),
            global_limit: global,
            per_client: Arc::new(Mutex::new(HashMap::new())),
            per_client_limit: per_client,
        }
    }

    /// Admits one more owner socket for `client_key`, or refuses with
    /// [`ApiError::SocketLimit`] when either limit is reached. The slot is held
    /// until the returned permit drops; a refusal holds nothing.
    pub fn try_admit(&self, client_key: String) -> Result<SocketPermit, ApiError> {
        self.admit_below(self.global_limit, client_key)
    }

    /// Admits one more socket on the public, account-less route for
    /// `client_key`. Refuses with [`ApiError::SocketLimit`] at the per-client
    /// limit, and once the instance holds the share of the instance-wide
    /// limit left after the owner reserve, counting owner sockets too.
    pub fn try_admit_public(&self, client_key: String) -> Result<SocketPermit, ApiError> {
        let reserve = self.global_limit / OWNER_RESERVE_DIVISOR;
        self.admit_below(self.global_limit - reserve, client_key)
    }

    fn admit_below(&self, ceiling: usize, client_key: String) -> Result<SocketPermit, ApiError> {
        // Every admit takes this lock first, so the live count read below
        // cannot rise before this call's own acquire: the ceiling check and
        // the admit are one step. A permit dropping meanwhile only lowers it.
        let mut counts = self
            .per_client
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let live = self.global_limit - self.global.available_permits();
        if live >= ceiling {
            return Err(ApiError::SocketLimit);
        }
        let global = self
            .global
            .clone()
            .try_acquire_owned()
            .map_err(|_full| ApiError::SocketLimit)?;
        let held = counts.get(&client_key).copied().unwrap_or(0);
        if held >= self.per_client_limit {
            return Err(ApiError::SocketLimit);
        }
        counts.insert(client_key.clone(), held + 1);
        Ok(SocketPermit {
            _global: global,
            client_key,
            per_client: self.per_client.clone(),
        })
    }
}

impl Default for SocketCap {
    fn default() -> Self {
        Self::new(MAX_LIVE_SOCKETS, MAX_LIVE_SOCKETS_PER_CLIENT)
    }
}

/// One admitted socket's slot in both counts; dropping it frees the slot.
pub struct SocketPermit {
    _global: OwnedSemaphorePermit,
    client_key: String,
    per_client: Arc<Mutex<HashMap<String, usize>>>,
}

impl Drop for SocketPermit {
    fn drop(&mut self) {
        let mut counts = self
            .per_client
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Removed at zero, so the map holds only clients with a live socket.
        match counts.get_mut(&self.client_key) {
            Some(held) if *held > 1 => *held -= 1,
            Some(_) => {
                counts.remove(&self.client_key);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(outcome: &Result<SocketPermit, ApiError>) -> bool {
        matches!(outcome, Err(ApiError::SocketLimit))
    }

    fn tracked_clients(cap: &SocketCap) -> usize {
        cap.per_client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    #[test]
    fn the_instance_wide_limit_refuses_past_it_and_a_dropped_permit_frees_a_slot() {
        let cap = SocketCap::new(2, 64);
        let first = cap.try_admit("192.0.2.1".into());
        let second = cap.try_admit("192.0.2.2".into());
        assert!(first.is_ok() && second.is_ok(), "the limit is admitted");

        assert!(
            refused(&cap.try_admit("192.0.2.3".into())),
            "one past the instance-wide limit is refused"
        );

        drop(first);
        assert!(
            cap.try_admit("192.0.2.3".into()).is_ok(),
            "a closed socket's slot is free again"
        );
    }

    #[test]
    fn the_per_client_limit_refuses_that_client_only() {
        let cap = SocketCap::new(64, 2);
        let a1 = cap.try_admit("192.0.2.1".into());
        let a2 = cap.try_admit("192.0.2.1".into());
        assert!(a1.is_ok() && a2.is_ok(), "the client's limit is admitted");

        assert!(
            refused(&cap.try_admit("192.0.2.1".into())),
            "one past the client's limit is refused"
        );
        assert!(
            cap.try_admit("192.0.2.2".into()).is_ok(),
            "another client is still admitted"
        );

        drop(a1);
        assert!(
            cap.try_admit("192.0.2.1".into()).is_ok(),
            "a closed socket frees its client's slot"
        );
    }

    #[test]
    fn a_per_client_refusal_holds_no_instance_wide_slot() {
        let cap = SocketCap::new(2, 1);
        let _a = cap.try_admit("192.0.2.1".into()).expect("admitted");
        assert!(refused(&cap.try_admit("192.0.2.1".into())));

        assert!(
            cap.try_admit("192.0.2.2".into()).is_ok(),
            "the refused attempt must not have kept the second instance-wide slot"
        );
    }

    #[test]
    fn an_instance_wide_refusal_holds_no_per_client_slot() {
        let cap = SocketCap::new(1, 1);
        let held = cap.try_admit("192.0.2.1".into()).expect("admitted");
        assert!(refused(&cap.try_admit("192.0.2.2".into())));

        drop(held);
        assert!(
            cap.try_admit("192.0.2.2".into()).is_ok(),
            "the refused client's count must not have been left at its limit"
        );
    }

    #[test]
    fn a_client_whose_sockets_all_closed_leaves_no_entry() {
        let cap = SocketCap::new(64, 64);
        let a = cap.try_admit("192.0.2.1".into()).expect("admitted");
        let b = cap.try_admit("192.0.2.1".into()).expect("admitted");
        drop(a);
        assert_eq!(tracked_clients(&cap), 1, "one socket still open");

        drop(b);
        assert_eq!(
            tracked_clients(&cap),
            0,
            "a client with no live socket is not remembered"
        );
    }

    // --- The owner reserve: a quarter of the instance-wide limit ---

    fn keyed(nth: usize) -> String {
        format!("198.51.{}.{}", nth / 256, nth % 256)
    }

    /// Admits `count` sockets through `admit`, each from its own client, and
    /// returns how many were admitted with their permits.
    fn admit_each(
        count: usize,
        from: usize,
        admit: impl Fn(String) -> Result<SocketPermit, ApiError>,
    ) -> Vec<SocketPermit> {
        (from..from + count)
            .filter_map(|nth| admit(keyed(nth)).ok())
            .collect()
    }

    #[test]
    fn a_public_socket_is_refused_at_three_quarters_while_an_owner_is_still_admitted() {
        let cap = SocketCap::new(8, 64);
        let public = admit_each(6, 0, |key| cap.try_admit_public(key));
        assert_eq!(
            public.len(),
            6,
            "arranged: three quarters of eight admitted"
        );

        assert!(
            refused(&cap.try_admit_public(keyed(100))),
            "the public route stops at three quarters of the instance-wide limit"
        );
        assert!(
            cap.try_admit(keyed(101)).is_ok(),
            "the reserve still admits an owner socket"
        );
    }

    #[test]
    fn owner_sockets_fill_the_whole_instance_wide_limit() {
        let cap = SocketCap::new(8, 64);
        let owners = admit_each(8, 0, |key| cap.try_admit(key));

        assert_eq!(
            owners.len(),
            8,
            "owner sockets are not stopped at the public ceiling"
        );
        assert!(
            refused(&cap.try_admit(keyed(100))),
            "one past the instance-wide limit is refused"
        );
    }

    #[test]
    fn owner_sockets_count_toward_the_public_ceiling() {
        let cap = SocketCap::new(8, 64);
        let owners = admit_each(6, 0, |key| cap.try_admit(key));
        assert_eq!(owners.len(), 6, "arranged: owners hold three quarters");

        assert!(
            refused(&cap.try_admit_public(keyed(100))),
            "the ceiling counts every live socket, not only public ones"
        );
    }

    #[test]
    fn a_mix_of_owner_and_public_sockets_reaches_the_public_ceiling_together() {
        let cap = SocketCap::new(8, 64);
        let _owners = admit_each(2, 0, |key| cap.try_admit(key));
        let public = admit_each(8, 10, |key| cap.try_admit_public(key));

        assert_eq!(
            public.len(),
            4,
            "two owner sockets leave four public slots under a ceiling of six"
        );
    }

    #[test]
    fn a_socket_closing_below_the_ceiling_readmits_a_public_socket() {
        let cap = SocketCap::new(4, 64);
        let mut held = admit_each(3, 0, |key| cap.try_admit_public(key));
        assert!(
            refused(&cap.try_admit_public(keyed(100))),
            "arranged: the public ceiling of three is reached"
        );

        held.pop();
        assert!(
            cap.try_admit_public(keyed(100)).is_ok(),
            "a closed socket's slot is open to the public route again"
        );
    }

    #[test]
    fn a_public_refusal_at_the_ceiling_holds_neither_slot() {
        let cap = SocketCap::new(4, 1);
        let mut owners = admit_each(3, 0, |key| cap.try_admit(key));
        assert!(
            refused(&cap.try_admit_public(keyed(100))),
            "arranged: refused at the ceiling"
        );

        assert!(
            cap.try_admit(keyed(101)).is_ok(),
            "the refused attempt must not have kept the last instance-wide slot"
        );
        owners.clear();
        assert!(
            cap.try_admit_public(keyed(100)).is_ok(),
            "the refused client's count must not have been left at its limit"
        );
    }

    #[test]
    fn the_public_route_keeps_the_per_client_limit() {
        let cap = SocketCap::new(64, 2);
        let _a1 = cap.try_admit_public("192.0.2.1".into()).expect("admitted");
        let _a2 = cap.try_admit("192.0.2.1".into()).expect("admitted");

        assert!(
            refused(&cap.try_admit_public("192.0.2.1".into())),
            "a client's owner and public sockets share its limit"
        );
        assert!(cap.try_admit_public("192.0.2.2".into()).is_ok());
    }

    #[test]
    fn the_default_cap_reserves_a_quarter_of_its_slots_for_owner_sockets() {
        let cap = SocketCap::default();
        let public = admit_each(MAX_LIVE_SOCKETS, 0, |key| cap.try_admit_public(key));
        assert_eq!(
            public.len(),
            1536,
            "public sockets stop at three quarters of 2048"
        );

        let owners = admit_each(MAX_LIVE_SOCKETS, 5000, |key| cap.try_admit(key));
        assert_eq!(owners.len(), 512, "the reserve is the other quarter");
    }

    #[test]
    fn the_owner_reserve_is_a_quarter_rounded_down() {
        let cap = SocketCap::new(7, 64);
        let public = admit_each(7, 0, |key| cap.try_admit_public(key));

        assert_eq!(
            public.len(),
            6,
            "a quarter of seven rounds down to one reserved slot"
        );
        assert!(
            cap.try_admit(keyed(100)).is_ok(),
            "the one reserved slot admits an owner socket"
        );
    }

    #[test]
    fn the_default_cap_is_the_ruled_pair() {
        let cap = SocketCap::default();
        assert_eq!(cap.global.available_permits(), MAX_LIVE_SOCKETS);
        assert_eq!(cap.per_client_limit, MAX_LIVE_SOCKETS_PER_CLIENT);
        assert_eq!((MAX_LIVE_SOCKETS, MAX_LIVE_SOCKETS_PER_CLIENT), (2048, 64));
    }
}
