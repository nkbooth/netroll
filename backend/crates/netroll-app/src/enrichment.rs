// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The late callbook fill: one background task per committed check-in runs the
//! autofill merge for it and appends what still fits. Best-effort by ruling:
//! a lost task, a miss or a refused lookup means no enrichment, never a retry.

use std::sync::{Arc, Mutex};

use netroll_domain::callsign::Callsign;
use netroll_domain::check_in::{Location, Name, parse_location, parse_name};
use netroll_domain::ports::Clock;
use netroll_domain::ports::identity::AccountStore;
use netroll_domain::ports::live::{
    CheckInEnrichment, EnrichOutcome, RosterMemoryStore, SessionWriteStore,
};
use netroll_domain::profile::{Grid, parse_grid};
use uuid::Uuid;

use crate::http::net_sessions::resolve_check_in_autofill;
use crate::lookup::{LookupOutcome, LookupService};
use crate::ws::publisher::CommitPublisher;

/// Where one enrichment task ended. Every arm but `Appended` means the entry
/// was left alone, and says why, so a test can tell "ran and chose not to"
/// from "never ran".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnrichmentOutcome {
    /// `checkin.enriched` was appended at `seq` and published.
    Appended {
        /// The appended event's seq.
        seq: u64,
    },
    /// The add already carried name, location and grid: no source was asked.
    NothingToFill,
    /// The sources were asked and none had anything for the empty fields.
    LookupMiss,
    /// The callbook could not be asked (rate-limited, or every attempted
    /// provider failed) and no other source filled anything.
    LookupUnavailable,
    /// The entry is gone, its callsign was corrected since the add, or every
    /// value offered met a field already filled.
    NoOp,
    /// The session closed or stalled before the answer arrived.
    NotLive,
    /// The session row is gone.
    Missing,
    /// The task failed before deciding: a panic or a storage error, logged by
    /// id. The ruling accepts the loss; nothing retries it.
    Lost,
}

/// One task's terminal report, pushed to the test sink as its last act.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrichmentReport {
    /// The check-in the task ran for.
    pub check_in_id: Uuid,
    /// Where it ended.
    pub outcome: EnrichmentOutcome,
}

/// The test-only sink: `None` in production, where the outcome goes to
/// `tracing` and the only cost is one `Option` check per task.
pub type EnrichmentSink = Arc<Mutex<Vec<EnrichmentReport>>>;

/// What the add handler hands the task: the committed entry and what the add
/// itself carried, so a full add asks no source at all.
#[derive(Debug, Clone)]
pub struct EnrichmentRequest {
    /// The session the entry is on.
    pub session_id: Uuid,
    /// The definition whose roster memory and profile scope the merge reads.
    pub definition_id: Uuid,
    /// The entry to fill.
    pub check_in_id: Uuid,
    /// The entry's callsign, the merge's key.
    pub callsign: Callsign,
    /// The name the add carried, if any.
    pub name: Option<Name>,
    /// The location the add carried, if any.
    pub location: Option<Location>,
    /// The grid the add carried, if any.
    pub grid: Option<Grid>,
    /// The logging account: its QRZ credentials and its lookup budget.
    pub acting_account_id: Uuid,
}

/// Runs the late fills: the ports the merge reads, the append and the publish.
#[derive(Clone)]
pub(crate) struct Enricher {
    accounts: Arc<dyn AccountStore + Send + Sync>,
    roster_memory: Arc<dyn RosterMemoryStore + Send + Sync>,
    session_writes: Arc<dyn SessionWriteStore + Send + Sync>,
    lookups: LookupService,
    publisher: CommitPublisher,
    clock: Arc<dyn Clock + Send + Sync>,
    sink: Option<EnrichmentSink>,
}

impl Enricher {
    /// Wires the enricher from the parts the state already holds. `publisher` is
    /// safe here: the task it runs on is not the request's, so the request
    /// deadline cannot drop a publish.
    pub(crate) fn new(
        accounts: Arc<dyn AccountStore + Send + Sync>,
        roster_memory: Arc<dyn RosterMemoryStore + Send + Sync>,
        session_writes: Arc<dyn SessionWriteStore + Send + Sync>,
        lookups: LookupService,
        publisher: CommitPublisher,
        clock: Arc<dyn Clock + Send + Sync>,
        sink: Option<EnrichmentSink>,
    ) -> Self {
        Self {
            accounts,
            roster_memory,
            session_writes,
            lookups,
            publisher,
            clock,
            sink,
        }
    }

    /// Spawns the task and drops its handle: the add's response never waits for
    /// a callbook. A panic inside is caught at the join and reported as `Lost`.
    pub(crate) fn spawn(self, request: EnrichmentRequest) {
        tokio::spawn(async move {
            let check_in_id = request.check_in_id;
            let session_id = request.session_id;
            let worker = {
                let enricher = self.clone();
                tokio::spawn(async move { enricher.run(request).await })
            };
            let outcome = match worker.await {
                Ok(outcome) => outcome,
                Err(error) => {
                    tracing::warn!(
                        net_session_id = %session_id,
                        check_in_id = %check_in_id,
                        class = crate::fault::join_failure(&error),
                        "enrichment task lost"
                    );
                    EnrichmentOutcome::Lost
                }
            };
            tracing::debug!(
                net_session_id = %session_id,
                check_in_id = %check_in_id,
                outcome = ?outcome,
                "enrichment finished"
            );
            if let Some(sink) = &self.sink {
                sink.lock()
                    .expect("enrichment sink")
                    .push(EnrichmentReport {
                        check_in_id,
                        outcome,
                    });
            }
        });
    }

    // Runs one enrichment to its end: the merge, the guarded append of what
    // still fits, and the publish. Ids only reach the log; never a name.
    async fn run(&self, request: EnrichmentRequest) -> EnrichmentOutcome {
        let offer_name = request.name.is_none();
        let offer_location = request.location.is_none();
        let offer_grid = request.grid.is_none();
        if !offer_name && !offer_location && !offer_grid {
            return EnrichmentOutcome::NothingToFill;
        }

        let (merged, lookup) = resolve_check_in_autofill(
            self.accounts.as_ref(),
            self.roster_memory.as_ref(),
            &self.lookups,
            request.acting_account_id,
            request.definition_id,
            &request.callsign,
        )
        .await;
        // Only the fields the add left empty are offered, so `source` names where
        // a fill came from rather than where a value the entry already held did.
        // The merge validated every value through the check-in grammar; parsing
        // again yields the typed value and drops anything that somehow fails.
        let name = offer_name
            .then_some(merged.name.as_deref())
            .flatten()
            .and_then(|raw| parse_name(raw).ok().flatten());
        let location = offer_location
            .then_some(merged.location.as_deref())
            .flatten()
            .and_then(|raw| parse_location(raw).ok().flatten());
        let grid = offer_grid
            .then_some(merged.grid.as_deref())
            .flatten()
            .and_then(|raw| parse_grid(raw).ok());
        let Some(source) = merged.source_of(name.is_some(), location.is_some(), grid.is_some())
        else {
            return match lookup {
                LookupOutcome::Unavailable => EnrichmentOutcome::LookupUnavailable,
                LookupOutcome::Found(_) | LookupOutcome::NotFound => EnrichmentOutcome::LookupMiss,
            };
        };

        let now = self.clock.now_epoch_millis();
        match self
            .session_writes
            .enrich_check_in(CheckInEnrichment {
                session_id: request.session_id,
                check_in_id: request.check_in_id,
                looked_up: &request.callsign,
                name: name.as_ref(),
                location: location.as_ref(),
                grid: grid.as_ref(),
                source,
                at_millis: now,
            })
            .await
        {
            Ok(EnrichOutcome::Enriched(event)) => {
                let seq = event.seq;
                self.publisher
                    .publish_commit(request.session_id, std::slice::from_ref(&event))
                    .await;
                EnrichmentOutcome::Appended { seq }
            }
            Ok(EnrichOutcome::NoOp) => EnrichmentOutcome::NoOp,
            Ok(EnrichOutcome::NotLive) => EnrichmentOutcome::NotLive,
            Ok(EnrichOutcome::Missing) => EnrichmentOutcome::Missing,
            Err(error) => {
                tracing::warn!(
                    net_session_id = %request.session_id,
                    check_in_id = %request.check_in_id,
                    class = error.class().as_str(),
                    sqlstate = error.sqlstate(),
                    "enrichment not appended"
                );
                EnrichmentOutcome::Lost
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use netroll_domain::lookup::{CallsignRecord, LookupError};
    use netroll_domain::ports::live::{RememberedStation, SessionEventStore};
    use netroll_domain::ports::lookup::QrzCredentialStore;
    use netroll_domain::ports::storage::StorageFuture;
    use netroll_domain::ports::{BoxFuture, CredentialCipher, LookupProvider};
    use netroll_domain::qrz::{CipherError, QrzCredentials, SealedQrzCredentials};

    use super::*;
    use crate::lookup::LookupCache;
    use crate::rate_limit::LookupRateLimiter;
    use crate::ws::hub::SessionHub;

    // The sources a full check-in never asks. A call panics the fill's own task, so
    // a test sees a `Lost` report where it expects `NothingToFill`.
    struct Unasked;

    impl RosterMemoryStore for Unasked {
        fn lookup<'a>(
            &'a self,
            _definition_id: Uuid,
            _callsign: &'a str,
        ) -> StorageFuture<'a, Option<RememberedStation>> {
            unreachable!("a full check-in asks no source")
        }
    }

    impl LookupProvider for Unasked {
        fn lookup<'a>(
            &'a self,
            _callsign: &'a str,
            _credentials: Option<&'a QrzCredentials>,
        ) -> BoxFuture<'a, Result<Option<CallsignRecord>, LookupError>> {
            unreachable!("a full check-in asks no source")
        }
    }

    impl QrzCredentialStore for Unasked {
        fn set<'a>(
            &'a self,
            _account_id: Uuid,
            _sealed: &'a SealedQrzCredentials,
        ) -> StorageFuture<'a, ()> {
            unreachable!("a full check-in asks no source")
        }

        fn get(&self, _account_id: Uuid) -> StorageFuture<'_, Option<SealedQrzCredentials>> {
            unreachable!("a full check-in asks no source")
        }

        fn delete(&self, _account_id: Uuid) -> StorageFuture<'_, ()> {
            unreachable!("a full check-in asks no source")
        }

        fn is_set(&self, _account_id: Uuid) -> StorageFuture<'_, bool> {
            unreachable!("a full check-in asks no source")
        }
    }

    impl CredentialCipher for Unasked {
        fn seal(
            &self,
            _account_id: Uuid,
            _creds: &QrzCredentials,
        ) -> Result<SealedQrzCredentials, CipherError> {
            unreachable!("a full check-in asks no source")
        }

        fn open(
            &self,
            _account_id: Uuid,
            _sealed: &SealedQrzCredentials,
        ) -> Result<QrzCredentials, CipherError> {
            unreachable!("a full check-in asks no source")
        }
    }

    /// An enricher for adds that leave nothing to fill: it reports each run to
    /// `sink`, and asking any source fails the run.
    pub(crate) fn enricher_with_no_sources<P>(ports: &Arc<P>, sink: &EnrichmentSink) -> Enricher
    where
        P: AccountStore + SessionEventStore + SessionWriteStore + Clock + Send + Sync + 'static,
    {
        let unasked = Arc::new(Unasked);
        let lookups = LookupService::new(
            unasked.clone(),
            unasked.clone(),
            unasked.clone(),
            unasked.clone(),
            Arc::new(LookupCache::new(ports.clone())),
            Arc::new(LookupRateLimiter::default()),
        );
        let publisher = CommitPublisher::for_unit_tests(Arc::new(SessionHub::new()), ports.clone());
        Enricher::new(
            ports.clone(),
            unasked,
            ports.clone(),
            lookups,
            publisher,
            ports.clone(),
            Some(sink.clone()),
        )
    }
}
