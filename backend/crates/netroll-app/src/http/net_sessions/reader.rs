// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! What authorizing against a session and summarizing it read, for a handler. The
//! authorizing methods are in `access.rs`, the summaries in `views.rs`.

use std::sync::Arc;

use netroll_domain::ports::identity::AccountStore;
use netroll_domain::ports::live::SessionEventStore;

use crate::use_cases::session_access::SessionAccess;

/// Reads a session for a handler: who may act on it, and its folded summary.
/// The first needs the net's owners and the second a callsign, so a handler that
/// wants no more than those from the net definitions or the accounts takes neither.
#[derive(Clone)]
pub(crate) struct SessionReader {
    pub(super) access: SessionAccess,
    pub(super) session_events: Arc<dyn SessionEventStore + Send + Sync>,
    pub(super) accounts: Arc<dyn AccountStore + Send + Sync>,
}

impl SessionReader {
    /// Wires the reader from the ports the state already holds.
    pub(crate) fn new(
        access: SessionAccess,
        session_events: Arc<dyn SessionEventStore + Send + Sync>,
        accounts: Arc<dyn AccountStore + Send + Sync>,
    ) -> Self {
        Self {
            access,
            session_events,
            accounts,
        }
    }
}
