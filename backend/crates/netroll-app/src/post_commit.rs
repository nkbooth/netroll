// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! What runs after a write committed, on a task the request deadline cannot drop.

use std::future::Future;
#[cfg(test)]
use std::sync::Arc;

use netroll_domain::event::SessionEvent;
#[cfg(test)]
use netroll_domain::ports::live::SessionEventStore;
use uuid::Uuid;

use crate::shutdown::Shutdown;
#[cfg(test)]
use crate::ws::hub::SessionHub;
use crate::ws::publisher::CommitPublisher;

/// The step after a commit panicked. The write itself stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("post-commit step panicked")]
pub(crate) struct PostCommitPanicked;

/// What a post-commit step is handed: the only publisher a request handler
/// may use (`tests/commit_publish_sites.rs` fails on any other), so a publish
/// never runs where the request deadline would drop it.
pub(crate) struct CommitTail {
    publisher: CommitPublisher,
}

impl CommitTail {
    /// Publishes one committed write's events, then its next station.
    pub(crate) async fn publish_committed(&self, session_id: Uuid, events: &[SessionEvent]) {
        self.publisher.publish_commit(session_id, events).await;
    }
}

/// Runs what a handler does after its write committed. A handler takes this and
/// never the publisher, which it could use where the deadline drops the publish.
#[derive(Clone)]
pub(crate) struct PostCommit {
    publisher: CommitPublisher,
    shutdown: Shutdown,
}

impl PostCommit {
    /// Steps publish through `publisher` and run on `shutdown`'s tracker.
    pub(crate) fn new(publisher: CommitPublisher, shutdown: Shutdown) -> Self {
        Self {
            publisher,
            shutdown,
        }
    }

    /// Steps that publish to `hub`, or panic, for a use case's unit tests.
    #[cfg(test)]
    pub(crate) fn for_unit_tests(
        hub: Arc<SessionHub>,
        session_events: Arc<dyn SessionEventStore + Send + Sync>,
        panics: bool,
    ) -> Self {
        let publisher =
            CommitPublisher::for_unit_tests(hub, session_events).with_panic_for_tests(panics);
        Self::new(publisher, Shutdown::new())
    }

    /// Runs `tail` (the publish, and any enrichment or delivery) on a task the
    /// request deadline cannot drop. The deadline then cuts only the handler's
    /// wait for it, so once the handler has seen its commit, a 503 cannot stop
    /// the publish. A deadline that fires while the commit itself is in flight
    /// can still leave the publish undone (deferred). An audit row is never
    /// here: it commits with its write. The task is tracked, so a shutdown drain
    /// waits for it. A panic inside it is reported as [`PostCommitPanicked`].
    pub(crate) async fn after_commit<F, Fut>(&self, tail: F) -> Result<(), PostCommitPanicked>
    where
        F: FnOnce(CommitTail) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let handle = CommitTail {
            publisher: self.publisher.clone(),
        };
        self.shutdown
            .spawn(tail(handle))
            .await
            .map_err(|_panicked| PostCommitPanicked)
    }

    /// [`Self::after_commit`] for a write whose only post-commit step is its
    /// publish.
    pub(crate) async fn publish_after_commit(
        &self,
        session_id: Uuid,
        events: Vec<SessionEvent>,
    ) -> Result<(), PostCommitPanicked> {
        self.after_commit(move |tail| async move {
            tail.publish_committed(session_id, &events).await;
        })
        .await
    }
}
