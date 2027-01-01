// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The one way a committed write reaches the live sockets: its events, then the
//! next station as it stood at that commit's last seq. A convention test refuses
//! any other publish of an event or a next delta in this crate.

use std::sync::Arc;
use std::time::Duration;

use netroll_domain::event::SessionEvent;
use netroll_domain::fold::replay;
use netroll_domain::ports::live::SessionEventStore;
use uuid::Uuid;

use crate::ws::hub::{NextDelta, SessionHub};

/// Publishes one commit's events and then its next station.
#[derive(Clone)]
pub struct CommitPublisher {
    hub: Arc<SessionHub>,
    session_events: Arc<dyn SessionEventStore + Send + Sync>,
    delay: Option<Duration>,
    panics: bool,
}

impl CommitPublisher {
    /// Wraps the hub the sockets subscribe to and the log the next station is
    /// folded from.
    pub fn new(
        hub: Arc<SessionHub>,
        session_events: Arc<dyn SessionEventStore + Send + Sync>,
    ) -> Self {
        Self {
            hub,
            session_events,
            delay: None,
            panics: false,
        }
    }

    /// Test-only: makes every publish panic on entry, standing in for a bug in
    /// a writer's post-commit step.
    pub fn with_panic_for_tests(mut self, panics: bool) -> Self {
        self.panics = panics;
        self
    }

    /// Test-only: waits `delay` before each publish, standing in for whatever
    /// a writer awaits between its commit and its publish.
    pub fn with_delay_for_tests(mut self, delay: Option<Duration>) -> Self {
        self.delay = delay;
        self
    }

    /// A publisher for a unit test, which has no state to take one from.
    #[cfg(test)]
    pub(crate) fn for_unit_tests(
        hub: Arc<SessionHub>,
        session_events: Arc<dyn SessionEventStore + Send + Sync>,
    ) -> Self {
        Self::new(hub, session_events)
    }

    /// Publishes `events`, the whole of one committed write in `seq` order, and
    /// then exactly one next delta folded from the log up to the last of them.
    ///
    /// MUST be called only after the write committed. The fold stops at the
    /// commit's own last seq rather than reading to the end, because another
    /// commit may already have landed, and an answer computed from it would be
    /// labelled with this commit's seq.
    pub async fn publish_commit(&self, session_id: Uuid, events: &[SessionEvent]) {
        debug_assert!(
            events.windows(2).all(|pair| pair[0].seq < pair[1].seq),
            "a commit's events are published in seq order"
        );
        assert!(!self.panics, "the test asked this publish to panic");
        if let Some(delay) = self.delay {
            tokio::time::sleep(delay).await;
        }
        for event in events {
            self.hub.publish(session_id, event);
        }
        let Some(last_seq) = events.last().map(|event| event.seq) else {
            return;
        };
        match self.session_events.events_since(session_id, 0).await {
            Ok(log) => {
                let through_commit: Vec<SessionEvent> =
                    log.into_iter().take_while(|e| e.seq <= last_seq).collect();
                self.hub
                    .publish_next(session_id, NextDelta::at(&replay(&through_commit, 0)));
            }
            // Not propagated: the write committed and its events went out, so
            // failing the request now would report a change that happened as one
            // that did not. A missed delta is replaced by the next commit's, and
            // every reconnect's snapshot or resume carries a fresh one.
            Err(error) => tracing::warn!(
                net_session_id = %session_id,
                seq = last_seq,
                class = error.class().as_str(),
                sqlstate = error.sqlstate(),
                "next station not published"
            ),
        }
    }
}
