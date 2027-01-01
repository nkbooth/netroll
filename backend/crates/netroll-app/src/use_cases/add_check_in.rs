// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Adds a check-in to a live session: a station an operator logs, or an account
//! checking itself in.

use std::sync::Arc;

use netroll_domain::authz::{Capability, Role, owns_check_in, role_has};
use netroll_domain::callsign::{Callsign, parse_callsign};
use netroll_domain::check_in::{CheckInSource, Location, Name, SignalReport, StayingStatus};
use netroll_domain::fold::replay;
use netroll_domain::net::wire::ViaWire;
use netroll_domain::ports::Clock;
use netroll_domain::ports::identity::AccountStore;
use netroll_domain::ports::live::{
    AddCheckInOutcome, NetSessionRow, NewCheckIn, SessionEventStore, SessionWriteStore,
};
use netroll_domain::ports::storage::StorageError;
use netroll_domain::profile::Grid;
use netroll_domain::session_sm::{self, SessionTransitionError};
use serde::Deserialize;
use uuid::Uuid;

use super::check_in_fields::{
    CheckInFieldError, parse_edit_grid, parse_edit_location, parse_edit_name,
    parse_edit_relayed_by, parse_edit_signal_report, parse_staying, parse_via,
};
use super::session_access::{AccessError, SessionAccess};
use super::session_read::account_callsign;
use crate::enrichment::{Enricher, EnrichmentRequest};
use crate::post_commit::{PostCommit, PostCommitPanicked};
use crate::rate_limit::SelfCheckInRateLimiter;

/// Add-a-check-in body. `clientEventId` is the magic bar's optimistic echo id:
/// the caller mints one per commit and the store reconciles the pending row when
/// the authoritative `checkin.added` echoes it; an omitted id is exempt from the
/// idempotency index.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Default))]
#[serde(rename_all = "camelCase")]
pub(crate) struct AddCheckInRequest {
    pub(crate) callsign: String,
    #[serde(default)]
    pub(crate) client_event_id: Option<Uuid>,
    /// STAFF-ONLY: when present the actor must hold `EditStaffFields`, or the add
    /// is refused 403 with no append. The server bounds it as a string only.
    #[serde(default)]
    pub(crate) signal_report: Option<String>,
    /// Omitted defaults to `in-and-out`. Not staff-gated: a participant may set
    /// their own staying.
    #[serde(default)]
    pub(crate) staying: Option<String>,
    /// Blank/absent → `None`.
    #[serde(default)]
    pub(crate) name: Option<String>,
    /// Free-text; blank/absent → `None`.
    #[serde(default)]
    pub(crate) location: Option<String>,
    /// Independent of `location`: one is a place name, the other a locator. Same
    /// grammar as the profile path; blank/absent → `None`.
    #[serde(default)]
    pub(crate) grid: Option<String>,
    /// WHICH way in this station arrived on: a connection of THIS session's frozen
    /// snapshot, or the operator's own words for a way the owner never listed.
    /// Absent means *nobody recorded it* and is never filled in from the export
    /// connection. An id the snapshot does not hold is refused 404 with no event
    /// appended: writing it would store a `via` no surface could render.
    ///
    /// Accepted on the SELF add path too: how a station got in is a fact about
    /// itself, like `staying`. Changing it afterwards is staff-only.
    #[serde(default)]
    pub(crate) via: Option<ViaWire>,
    /// WHICH STATION passed this check-in's traffic, as a callsign. Absent means
    /// *not relayed*. Distinct from `via`: one records how the traffic travelled,
    /// the other who passed it.
    ///
    /// Refused on the SELF add path with a 403 on PRESENCE, like `signal_report`:
    /// a participant self-checking in reached the net through the app, so there
    /// is no relaying station in that act.
    #[serde(default)]
    pub(crate) relayed_by: Option<String>,
}

/// What an accepted add came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AddOutcome {
    /// The check-in was appended and published.
    Added,
    /// This account is checked in already. The row is the one authorization
    /// loaded, so the answer needs no second read of it.
    AlreadyCheckedIn(Box<NetSessionRow>),
    /// The store holds this check-in already, and appended nothing.
    Duplicate,
}

/// Why an add was refused.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AddCheckInError {
    /// The session is absent, or the account may not check in to it.
    #[error(transparent)]
    Access(#[from] AccessError),
    /// The session takes no check-ins now.
    #[error(transparent)]
    Session(#[from] SessionTransitionError),
    /// A field did not parse.
    #[error(transparent)]
    Field(#[from] CheckInFieldError),
    /// A field this caller may not send.
    #[error("a field this caller may not send")]
    Forbidden,
    /// The acting account no longer exists.
    #[error("the acting account is gone")]
    AccountGone,
    /// The acting account has not proven its email address.
    #[error("the acting account's email is unverified")]
    EmailUnverified,
    /// The acting account has no callsign to check in with.
    #[error("the acting account has no callsign")]
    CallsignRequired,
    /// Net control blocked the acting account from this session.
    #[error("the acting account is blocked from the session")]
    Blocked,
    /// The acting account has checked in too often.
    #[error("too many self check-ins")]
    RateLimited {
        /// Seconds until another is admitted.
        retry_after_secs: u64,
    },
    /// A read or the write failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// The check-in stands, and the step after it panicked.
    #[error(transparent)]
    PostCommit(#[from] PostCommitPanicked),
}

/// Adds a check-in to a live session.
#[derive(Clone)]
pub(crate) struct AddCheckIn {
    pub(crate) access: SessionAccess,
    pub(crate) accounts: Arc<dyn AccountStore + Send + Sync>,
    pub(crate) session_events: Arc<dyn SessionEventStore + Send + Sync>,
    pub(crate) session_writes: Arc<dyn SessionWriteStore + Send + Sync>,
    pub(crate) self_check_in_limiter: Arc<SelfCheckInRateLimiter>,
    pub(crate) clock: Arc<dyn Clock + Send + Sync>,
    pub(crate) enricher: Enricher,
    pub(crate) post_commit: PostCommit,
}

// What one of the two arms makes of a request.
struct ParsedCheckIn {
    callsign: Callsign,
    signal_report: Option<SignalReport>,
    staying: StayingStatus,
    name: Option<Name>,
    location: Option<Location>,
    grid: Option<Grid>,
    source: CheckInSource,
    added_by_callsign: Option<Callsign>,
}

impl AddCheckIn {
    /// Adds the check-in and returns the caller's role with what it came to.
    ///
    /// Gated on `SelfCheckIn`, the floor every authenticated role holds, so an
    /// absent session is still reported before a refusal; the staff-vs-self branch
    /// is decided by whether the caller also holds `LogCheckIn`. `ensure_writable`
    /// is the fast-path pre-check; the store's guarded write is the authority, in
    /// the same transaction as the `checkin.added` append.
    pub(crate) async fn add(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        request: AddCheckInRequest,
    ) -> Result<(Role, AddOutcome), AddCheckInError> {
        let (session, role) = self
            .access
            .authorize_session_role(session_id, account_id, Capability::SelfCheckIn)
            .await?;

        // Fast-path pre-check; the guarded write below is the authority.
        session_sm::ensure_writable(session.lifecycle, session.control_state)?;

        // `via` is validated against this session's FROZEN snapshot before either
        // arm runs: the answer is identical on both, and a bad id must 404 with no
        // event appended regardless of who is writing.
        let via = parse_via(request.via.as_ref(), &session)?;
        // A `relayedBy` from a caller without `LogCheckIn` is a 403 on mere PRESENCE:
        // a participant self-checking in reached the net through the app, so there
        // was no relaying station. It sits before the PARSE so the refusal never
        // reveals which relaying callsigns would have parsed, and before the LIMITER
        // so a claim this path can never accept costs no quota.
        if request.relayed_by.is_some() && !role_has(role, Capability::LogCheckIn) {
            return Err(AddCheckInError::Forbidden);
        }
        // Must say `relayed-by`, never `callsign`: the request's own callsign was fine.
        let relayed_by = parse_edit_relayed_by(request.relayed_by.as_deref())?;

        let parsed = if role_has(role, Capability::LogCheckIn) {
            self.staff_fields(role, account_id, &request).await?
        } else {
            match self.self_fields(session_id, account_id, &request).await? {
                Some(parsed) => parsed,
                None => return Ok((role, AddOutcome::AlreadyCheckedIn(Box::new(session)))),
            }
        };

        let now = self.clock.now_epoch_millis();
        let check_in_id = Uuid::now_v7();
        // `None` for the basic form, `Some(id)` for the magic bar, so the frontend
        // store's `reconcilePending` has an id to match the authoritative echo on.
        let added_event = match self
            .session_writes
            .add_check_in(NewCheckIn {
                session_id,
                callsign: &parsed.callsign,
                check_in_id,
                client_event_id: request.client_event_id,
                signal_report: parsed.signal_report.as_ref(),
                staying: parsed.staying,
                name: parsed.name.as_ref(),
                location: parsed.location.as_ref(),
                grid: parsed.grid.as_ref(),
                source: parsed.source,
                via: via.as_ref(),
                relayed_by: relayed_by.as_ref(),
                added_by_callsign: parsed.added_by_callsign.as_ref(),
                actor_id: Some(account_id),
                at_millis: now,
            })
            .await?
        {
            AddCheckInOutcome::Added(event) => event,
            // Already recorded: the SAME (session, clientEventId) hit the partial
            // unique index (a double-click, or a retry after a slow response that
            // committed), or this account's other self check-in won a race against
            // this one. Do NOT double-publish, or the frontend renders a phantom
            // second row.
            AddCheckInOutcome::Duplicate => return Ok((role, AddOutcome::Duplicate)),
            // Lost the check-then-act race against a concurrent close: the same 409
            // a sequential add on a closed session already gets, but no event was
            // appended for this request.
            AddCheckInOutcome::NotLive => {
                return Err(SessionTransitionError::AlreadyClosed.into());
            }
            // Vanished between the ownership load above and this write — treat
            // exactly like any other raced-to-deleted lookup.
            AddCheckInOutcome::Missing => return Err(AccessError::NotFound.into()),
            // The out-of-transaction pre-check in the self arm passed, but the
            // adapter's re-fold INSIDE the guarded transaction caught a block that
            // committed in the gap. Same 403 the pre-check returns; no event appended.
            AddCheckInOutcome::AccountBlocked => return Err(AddCheckInError::Blocked),
        };
        // Ids only; the callsign is public radio data but parity with the other
        // handlers keeps it out of the log line.
        tracing::info!(
            account_id = %account_id,
            net_session_id = %session_id,
            net_definition_id = %session.definition_id,
            "net session check-in added"
        );

        // POST-COMMIT, notify-only, BEFORE the caller folds a summary.
        // `SessionHub` fans out to owner and public streams alike; the public
        // serializer redacts.
        let enricher = self.enricher.clone();
        let enrichment = EnrichmentRequest {
            session_id,
            definition_id: session.definition_id,
            check_in_id,
            callsign: parsed.callsign,
            name: parsed.name,
            location: parsed.location,
            grid: parsed.grid,
            acting_account_id: account_id,
        };
        self.post_commit
            .after_commit(move |tail| async move {
                tail.publish_committed(session_id, std::slice::from_ref(&added_event))
                    .await;
                // The late callbook fill, after the add's own publish and never
                // awaited: the 201 does not wait for a callbook, and a duplicate add
                // (above) spawns nothing because its entry already ran one.
                enricher.spawn(enrichment);
            })
            .await?;

        Ok((role, AddOutcome::Added))
    }

    // Staff path: any callsign, staff fields gated on EditStaffFields.
    async fn staff_fields(
        &self,
        role: Role,
        account_id: Uuid,
        request: &AddCheckInRequest,
    ) -> Result<ParsedCheckIn, AddCheckInError> {
        let callsign = parse_callsign(&request.callsign).map_err(CheckInFieldError::Callsign)?;

        // A Relay holds `LogCheckIn` but NOT `EditStaffFields`, so a Relay
        // sending a report is a 403 with NO append. Gate on PRESENCE before
        // parsing; a blank report is `None`.
        if request.signal_report.is_some() && !role_has(role, Capability::EditStaffFields) {
            return Err(AddCheckInError::Forbidden);
        }
        let signal_report = parse_edit_signal_report(request.signal_report.as_deref())?;
        let staying = parse_staying(request.staying.as_deref())?;
        let name = parse_edit_name(request.name.as_deref())?;
        let location = parse_edit_location(request.location.as_deref())?;
        let grid = parse_edit_grid(request.grid.as_deref())?;
        // Stored on the event at add, so the owner console names the logger even
        // after their account is gone; a self check-in names nobody.
        let added_by_callsign = account_callsign(self.accounts.as_ref(), account_id)
            .await?
            .map(|call| parse_callsign(&call).map_err(CheckInFieldError::Callsign))
            .transpose()?;
        Ok(ParsedCheckIn {
            callsign,
            signal_report,
            staying,
            name,
            location,
            grid,
            source: CheckInSource::Staff,
            added_by_callsign,
        })
    }

    // Self path: a rank-0 Participant checking THEMSELVES in; `None` when they
    // already are. The staff path stays ungoverned (operators legitimately
    // burst-log); here the limiter keys on the account id, because IP-keying would
    // collapse NAT'd participants.
    //
    // Preconditions that can never succeed are checked BEFORE the limiter
    // is charged, so a broken profile cannot self-inflict a 429 on the
    // first attempt after it is fixed. Every request that COULD touch an
    // entry, including the idempotent re-add below, is still charged.
    async fn self_fields(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        request: &AddCheckInRequest,
    ) -> Result<Option<ParsedCheckIn>, AddCheckInError> {
        let account = self
            .accounts
            .find_by_id(account_id)
            .await?
            .ok_or(AddCheckInError::AccountGone)?;

        // The server re-checks regardless of the client gate.
        if account.email_verified_at_millis.is_none() {
            return Err(AddCheckInError::EmailUnverified);
        }
        // The frontend routes this 4xx to callsign setup. The body's
        // `callsign` is IGNORED, so no arbitrary-callsign injection is possible.
        let callsign_str = account.callsign.ok_or(AddCheckInError::CallsignRequired)?;
        let callsign = parse_callsign(&callsign_str).map_err(CheckInFieldError::Callsign)?;

        // One fold serves both the blocklist check here and the idempotency
        // check below, read BEFORE the limiter is charged so a blocked account
        // never spends a burst cell.
        let events = self.session_events.events_since(session_id, 0).await?;
        let folded = replay(&events, 0);

        // Keyed on the ACCOUNT id, never the callsign string, so re-attempting
        // under another callsign is still refused: 403, NO event, NO limiter
        // charge. Fast path only: this fold is not atomic with the write, so
        // the store's `add_check_in` re-checks the blocklist inside its own
        // transaction, which is what closes the race against a concurrent block.
        if folded.blocked_account_ids.contains(&account_id) {
            return Err(AddCheckInError::Blocked);
        }

        if let Err(retry_after_secs) = self.self_check_in_limiter.check(&account_id.to_string()) {
            return Err(AddCheckInError::RateLimited { retry_after_secs });
        }

        // Mere PRESENCE of a signal report is a 403 with no append;
        // precedence/traffic are not add-time fields at all. `relayedBy` was
        // refused before this arm, before the limiter, and that refusal is what
        // makes the check-in history and the personal-data export carry no relaying
        // station BY CONSTRUCTION: a `source = 'self'` row cannot hold one.
        if request.signal_report.is_some() {
            return Err(AddCheckInError::Forbidden);
        }

        // A participant may name a LISTED way in, a choice among ids the owner
        // published, but may NOT write free text: that is participant-supplied
        // PROSE rendered unfiltered on the unauthenticated public roster, the
        // same class as `publicNote`, which is staff-only. Net control still
        // records an unlisted connection mid-net, on the staff path.
        if matches!(request.via, Some(ViaWire::Unlisted { .. })) {
            return Err(AddCheckInError::Forbidden);
        }

        // Derived from the account profile, never the body. `Account.grid` is
        // stored as a plain `Option<String>`, so it is RE-parsed through the
        // same guard, exactly as `location` is.
        let name = parse_edit_name(account.display_name.as_deref())?;
        let location = parse_edit_location(account.location.as_deref())?;
        let grid = parse_edit_grid(account.grid.as_deref())?;
        // `staying` IS the participant's own toggle.
        let staying = parse_staying(request.staying.as_deref())?;

        // A second self-add for an account that already holds a self-entry
        // makes no duplicate row and no error. This spares
        // the common repeat a write transaction; the repository's check under
        // the row lock is the one two racing requests cannot both pass.
        let already_checked_in = folded
            .roster
            .iter()
            .any(|e| owns_check_in(e.source, e.added_by, account_id));
        Ok((!already_checked_in).then_some(ParsedCheckIn {
            callsign,
            signal_report: None,
            staying,
            name,
            location,
            grid,
            source: CheckInSource::SelfService,
            added_by_callsign: None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use netroll_domain::callsign::CallsignError;
    use netroll_domain::check_in::{
        CheckInSource, StayingStatus, parse_location, parse_name, parse_signal_report,
    };
    use netroll_domain::event::{SessionEvent, SessionEventBody};
    use netroll_domain::fold::{ControlState, SessionLifecycle};
    use netroll_domain::net::connection::{Via, ViaError};
    use netroll_domain::ports::live::AddCheckInOutcome;
    use netroll_domain::profile::{GridError, ProfileError, parse_grid};

    use super::*;
    use crate::enrichment::test_support::enricher_with_no_sources;
    use crate::enrichment::{EnrichmentOutcome, EnrichmentReport, EnrichmentSink};
    use crate::use_cases::fakes::{
        CONNECTION, Call, ENTRY, LOGGER, NOW, OWNER, Ports, SESSION, STRANGER, WrittenAdd, account,
        call, event, fault, live_session, queued, self_entry, settle, staff_entry, started,
    };
    use crate::ws::hub::{SessionHub, SessionSubscription};

    // What the limiter admits back to back.
    const BURST: usize = 10;

    struct Bench {
        ports: Arc<Ports>,
        add: AddCheckIn,
        socket: SessionSubscription,
        sink: EnrichmentSink,
    }

    impl Bench {
        fn new() -> Self {
            Self::with_step(false)
        }

        fn with_step(panics: bool) -> Self {
            let ports = Ports::new();
            let hub = Arc::new(SessionHub::new());
            let sink = EnrichmentSink::default();
            Self {
                socket: hub.subscribe(SESSION),
                add: AddCheckIn {
                    access: ports.access(),
                    accounts: ports.clone(),
                    session_events: ports.clone(),
                    session_writes: ports.clone(),
                    self_check_in_limiter: Arc::new(
                        SelfCheckInRateLimiter::with_slow_refill_for_tests(),
                    ),
                    clock: ports.clone(),
                    enricher: enricher_with_no_sources(&ports, &sink),
                    post_commit: PostCommit::for_unit_tests(hub, ports.clone(), panics),
                },
                ports,
                sink,
            }
        }

        async fn add_as(
            &self,
            account_id: Uuid,
            request: AddCheckInRequest,
        ) -> Result<(Role, AddOutcome), AddCheckInError> {
            let answer = self.add.add(SESSION, account_id, request).await;
            settle().await;
            answer
        }

        // A caller who logs check-ins, and whose stored callsign is W3LOG.
        fn for_logger(self) -> Self {
            self.ports.authorizes_as(Some(Role::Logger));
            self.ports.accounts.push(Ok(Some(account(LOGGER, "W3LOG"))));
            self
        }

        // A participant with a full profile, whose session log is `log`.
        fn for_participant(self, log: Vec<SessionEvent>) -> Self {
            self.ports.authorizes_as(None);
            self.ports
                .accounts
                .push(Ok(Some(account(STRANGER, "W2BCD"))));
            self.ports.logs.push(Ok(log));
            self
        }

        fn stores(self, outcome: AddCheckInOutcome) -> Self {
            self.ports.adds.push(Ok(outcome));
            self
        }

        // The write is accepted, and the publish after it can read the log.
        fn stores_it(self) -> Self {
            let added = staff_entry(2, "W5ABC", LOGGER);
            self.ports.logs.push(Ok(vec![started(), added.clone()]));
            self.stores(AddCheckInOutcome::Added(added))
        }

        fn written(&self) -> WrittenAdd {
            match self.ports.writes().as_slice() {
                [Call::Add(written)] => (**written).clone(),
                other => panic!("one add is written, not {other:?}"),
            }
        }

        fn assert_nothing_happened(&mut self, why: &str) {
            assert_eq!(self.ports.writes(), [], "{why}: nothing is written");
            self.assert_nothing_followed(why);
        }

        fn assert_nothing_followed(&mut self, why: &str) {
            assert_eq!(
                queued(&mut self.socket),
                Vec::<String>::new(),
                "{why}: nothing is published"
            );
            assert_eq!(*self.sink.lock().unwrap(), [], "{why}: no fill is started");
        }

        // How many more self check-ins the limiter has for the participant.
        fn quota_left(&self) -> usize {
            let key = STRANGER.to_string();
            (0..BURST + 1)
                .take_while(|_| self.add.self_check_in_limiter.check(&key).is_ok())
                .count()
        }
    }

    // A station's own words, with every field a fill could offer already there.
    fn full() -> AddCheckInRequest {
        AddCheckInRequest {
            callsign: "w5abc".to_owned(),
            name: Some("Ada".to_owned()),
            location: Some("Hartford".to_owned()),
            grid: Some("EM12".to_owned()),
            ..AddCheckInRequest::default()
        }
    }

    fn too_long() -> Option<String> {
        Some("x".repeat(3_000))
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    fn unlisted(text: &str) -> Option<ViaWire> {
        Some(ViaWire::Unlisted {
            text: text.to_owned(),
        })
    }

    #[tokio::test]
    async fn an_add_to_an_absent_session_is_refused_as_absent() {
        let mut bench = Bench::new();
        bench.ports.sessions.push(Ok(None));

        let answer = bench.add_as(LOGGER, full()).await;

        assert_eq!(answer, Err(AccessError::NotFound.into()));
        bench.assert_nothing_happened("absent");
    }

    #[tokio::test]
    async fn an_add_to_a_closed_or_paused_session_is_refused_before_its_fields() {
        let mut closed = live_session();
        closed.lifecycle = SessionLifecycle::Closed;
        let mut paused = live_session();
        paused.control_state = ControlState::Stalled;
        for (row, expected) in [
            (closed, SessionTransitionError::AlreadyClosed),
            (paused, SessionTransitionError::SessionPaused),
        ] {
            for (account, granted) in [(LOGGER, Some(Role::Logger)), (STRANGER, None)] {
                let mut bench = Bench::new();
                bench.ports.authorizes(row.clone(), granted);

                let answer = bench
                    .add_as(
                        account,
                        AddCheckInRequest {
                            via: unlisted(""),
                            ..full()
                        },
                    )
                    .await;

                assert_eq!(answer, Err(expected.into()));
                bench.assert_nothing_happened("not writable");
                assert_eq!(bench.quota_left(), BURST, "nothing is charged");
            }
        }
    }

    #[tokio::test]
    async fn a_participants_unreadable_way_in_is_refused_and_not_charged() {
        let mut bench = Bench::new();
        bench.ports.authorizes_as(None);

        let answer = bench
            .add_as(
                STRANGER,
                AddCheckInRequest {
                    via: unlisted(""),
                    ..full()
                },
            )
            .await;

        assert!(
            matches!(
                answer,
                Err(AddCheckInError::Field(CheckInFieldError::Via(_)))
            ),
            "{answer:?}"
        );
        bench.assert_nothing_happened("way in");
        assert_eq!(bench.quota_left(), BURST);
    }

    #[tokio::test]
    async fn each_field_an_operator_gets_wrong_is_refused_by_name() {
        use CheckInFieldError as F;
        let long = ProfileError::TooLong { max_chars: 0 };
        let same_field = |a: &F, b: &F| std::mem::discriminant(a) == std::mem::discriminant(b);
        let with = |change: fn(&mut AddCheckInRequest)| {
            let mut request = full();
            change(&mut request);
            request
        };
        let staying = StayingStatus::try_from("no such token").unwrap_err();
        for (request, expected) in [
            (
                with(|r| {
                    r.via = Some(ViaWire::Connection {
                        connection_id: ENTRY,
                    });
                }),
                F::UnknownConnection,
            ),
            (with(|r| r.via = unlisted(" ")), F::Via(ViaError::Blank)),
            (
                with(|r| r.relayed_by = some("!!")),
                F::RelayedBy(CallsignError::Empty),
            ),
            (
                with(|r| r.callsign = "!!".to_owned()),
                F::Callsign(CallsignError::Empty),
            ),
            (
                with(|r| r.signal_report = too_long()),
                F::SignalReport(long),
            ),
            (
                with(|r| r.staying = some("no such token")),
                F::Staying(staying),
            ),
            (with(|r| r.name = too_long()), F::Name(long)),
            (with(|r| r.location = too_long()), F::Location(long)),
            (with(|r| r.grid = some("!!")), F::Grid(GridError::Empty)),
        ] {
            let mut bench = Bench::new();
            bench.ports.authorizes_as(Some(Role::Logger));

            let answer = bench.add_as(LOGGER, request).await;

            match answer {
                Err(AddCheckInError::Field(field)) if same_field(&field, &expected) => {}
                other => panic!("{expected:?} expected, not {other:?}"),
            }
            bench.assert_nothing_happened("a field is wrong");
        }
    }

    #[tokio::test]
    async fn a_relay_may_not_send_a_report_even_one_that_would_not_parse() {
        for report in ["59".to_owned(), "x".repeat(3_000)] {
            let mut bench = Bench::new();
            bench.ports.authorizes_as(Some(Role::Relay));

            let answer = bench
                .add_as(
                    LOGGER,
                    AddCheckInRequest {
                        signal_report: Some(report),
                        ..full()
                    },
                )
                .await;

            assert_eq!(answer, Err(AddCheckInError::Forbidden));
            bench.assert_nothing_happened("a report from a Relay");
        }
    }

    #[tokio::test]
    async fn an_operators_check_in_is_written_as_sent_with_the_loggers_callsign() {
        let bench = Bench::new().for_logger().stores_it();
        let client_event_id = Some(Uuid::from_u128(77));

        let answer = bench
            .add_as(
                LOGGER,
                AddCheckInRequest {
                    client_event_id,
                    signal_report: some("59"),
                    staying: some("staying-for-comments"),
                    via: Some(ViaWire::Connection {
                        connection_id: CONNECTION,
                    }),
                    relayed_by: some("w9xyz"),
                    ..full()
                },
            )
            .await;

        assert_eq!(answer, Ok((Role::Logger, AddOutcome::Added)));
        let written = bench.written();
        assert_ne!(written.check_in_id, Uuid::nil());
        assert_eq!(
            written,
            WrittenAdd {
                session_id: SESSION,
                callsign: call("W5ABC"),
                check_in_id: written.check_in_id,
                client_event_id,
                signal_report: parse_signal_report("59").unwrap(),
                staying: StayingStatus::StayingForComments,
                name: parse_name("Ada").unwrap(),
                location: parse_location("Hartford").unwrap(),
                grid: parse_grid("EM12").ok(),
                source: CheckInSource::Staff,
                via: Some(Via::Connection(CONNECTION)),
                relayed_by: Some(call("W9XYZ")),
                added_by_callsign: Some(call("W3LOG")),
                actor_id: Some(LOGGER),
                at_millis: NOW,
            }
        );
        let calls = bench.ports.calls();
        let read_before_the_write = calls
            .iter()
            .take_while(|call| !matches!(call, Call::Add(_)))
            .any(|call| matches!(call, Call::EventsSince(..)));
        assert!(
            !read_before_the_write,
            "an operator's add reads no log before its write"
        );
    }

    #[tokio::test]
    async fn blank_optional_fields_are_written_as_nothing() {
        let bench = Bench::new()
            .for_logger()
            .stores(AddCheckInOutcome::Duplicate);
        let blank = || some("  ");

        let answer = bench
            .add_as(
                LOGGER,
                AddCheckInRequest {
                    callsign: "w5abc".to_owned(),
                    signal_report: blank(),
                    name: blank(),
                    location: blank(),
                    grid: blank(),
                    relayed_by: blank(),
                    ..AddCheckInRequest::default()
                },
            )
            .await;

        assert_eq!(answer, Ok((Role::Logger, AddOutcome::Duplicate)));
        let written = bench.written();
        assert_eq!(
            (written.name, written.location, written.grid),
            (None, None, None)
        );
        assert_eq!((written.signal_report, written.relayed_by), (None, None));
        assert_eq!(
            (written.via, written.staying),
            (None, StayingStatus::InAndOut)
        );
    }

    #[tokio::test]
    async fn a_logger_with_no_callsign_still_logs_and_one_that_does_not_parse_does_not() {
        for (stored, refused) in [(None, false), (some("!!"), true)] {
            let mut bench = Bench::new();
            bench.ports.authorizes_as(Some(Role::Logger));
            let mut logger = account(LOGGER, "W3LOG");
            logger.callsign = stored;
            bench.ports.accounts.push(Ok(Some(logger)));
            bench.ports.adds.push(Ok(AddCheckInOutcome::Duplicate));

            let answer = bench.add_as(LOGGER, full()).await;

            if refused {
                assert!(matches!(
                    answer,
                    Err(AddCheckInError::Field(CheckInFieldError::Callsign(_)))
                ));
                bench.assert_nothing_happened("the logger's callsign");
            } else {
                assert_eq!(answer, Ok((Role::Logger, AddOutcome::Duplicate)));
                assert_eq!(bench.written().added_by_callsign, None);
            }
        }
    }

    #[tokio::test]
    async fn a_self_check_in_that_could_never_succeed_is_refused_and_not_charged() {
        let unproven = |change: fn(&mut netroll_domain::model::account::Account)| {
            let mut stored = account(STRANGER, "W2BCD");
            change(&mut stored);
            Ok(Some(stored))
        };
        let blocked = event(
            2,
            Some(OWNER),
            SessionEventBody::StationBlocked {
                account_id: STRANGER,
            },
        );
        let readable = || Ok(vec![started()]);
        for (stored, log, expected) in [
            (Ok(None), readable(), AddCheckInError::AccountGone),
            (Err(fault()), readable(), fault().into()),
            (
                unproven(|a| a.email_verified_at_millis = None),
                readable(),
                AddCheckInError::EmailUnverified,
            ),
            (
                unproven(|a| a.callsign = None),
                readable(),
                AddCheckInError::CallsignRequired,
            ),
            (
                unproven(|a| a.callsign = Some(String::new())),
                readable(),
                CheckInFieldError::Callsign(CallsignError::Empty).into(),
            ),
            (unproven(|_| ()), Err(fault()), fault().into()),
            (
                unproven(|_| ()),
                Ok(vec![started(), blocked]),
                AddCheckInError::Blocked,
            ),
        ] {
            let mut bench = Bench::new();
            bench.ports.authorizes_as(None);
            bench.ports.accounts.push(stored);
            bench.ports.logs.push(log);

            // A report is refused too, but only once the request is charged.
            let answer = bench
                .add_as(
                    STRANGER,
                    AddCheckInRequest {
                        signal_report: some("59"),
                        ..full()
                    },
                )
                .await;

            let why = format!("{expected:?}");
            assert_eq!(answer, Err(expected));
            bench.assert_nothing_happened(&why);
            assert_eq!(bench.quota_left(), BURST, "{why}: nothing is charged");
        }
    }

    #[tokio::test]
    async fn a_relaying_station_on_a_self_check_in_is_refused_unread_and_not_charged() {
        let mut bench = Bench::new();
        bench.ports.authorizes_as(None);

        let answer = bench
            .add_as(
                STRANGER,
                AddCheckInRequest {
                    relayed_by: some("!!"),
                    ..full()
                },
            )
            .await;

        assert_eq!(answer, Err(AddCheckInError::Forbidden));
        bench.assert_nothing_happened("relayed by");
        assert_eq!(bench.quota_left(), BURST);
    }

    #[tokio::test]
    async fn a_self_check_in_refused_for_what_it_carries_is_charged() {
        type Change = fn(&mut AddCheckInRequest, &mut netroll_domain::model::account::Account);
        type Refusal = fn(&AddCheckInError) -> bool;
        let forbidden: Refusal = |e| *e == AddCheckInError::Forbidden;
        let cases: [(Change, Refusal); 7] = [
            (|r, _| r.signal_report = some("59"), forbidden),
            (|r, _| r.signal_report = some("  "), forbidden),
            (|r, _| r.via = unlisted("phone patch"), forbidden),
            (
                |_, a| a.display_name = too_long(),
                |e| matches!(e, AddCheckInError::Field(CheckInFieldError::Name(_))),
            ),
            (
                |_, a| a.location = too_long(),
                |e| matches!(e, AddCheckInError::Field(CheckInFieldError::Location(_))),
            ),
            (
                |_, a| a.grid = some("!!"),
                |e| matches!(e, AddCheckInError::Field(CheckInFieldError::Grid(_))),
            ),
            (
                |r, _| r.staying = some("no such token"),
                |e| matches!(e, AddCheckInError::Field(CheckInFieldError::Staying(_))),
            ),
        ];
        for (index, (change, is_expected)) in cases.into_iter().enumerate() {
            let mut bench = Bench::new();
            let mut request = full();
            let mut stored = account(STRANGER, "W2BCD");
            change(&mut request, &mut stored);
            bench.ports.authorizes_as(None);
            bench.ports.accounts.push(Ok(Some(stored)));
            bench.ports.logs.push(Ok(vec![started()]));

            let refusal = bench.add_as(STRANGER, request).await.unwrap_err();

            assert!(is_expected(&refusal), "case {index}: {refusal:?}");
            bench.assert_nothing_happened("what it carries");
            assert_eq!(
                bench.quota_left(),
                BURST - 1,
                "case {index}: one is charged"
            );
        }
    }

    #[tokio::test]
    async fn a_participant_past_the_quota_is_refused_with_when_to_retry() {
        let mut bench = Bench::new().for_participant(vec![started()]);
        assert_eq!(bench.quota_left(), BURST, "arranged: the quota is spent");

        // The report would be refused next, so the quota is what answers.
        let answer = bench
            .add_as(
                STRANGER,
                AddCheckInRequest {
                    signal_report: some("59"),
                    ..full()
                },
            )
            .await;

        match answer {
            Err(AddCheckInError::RateLimited { retry_after_secs }) => {
                assert!(retry_after_secs >= 1, "{retry_after_secs}");
            }
            other => panic!("rate limited, not {other:?}"),
        }
        bench.assert_nothing_happened("past the quota");
    }

    #[tokio::test]
    async fn an_operator_past_a_participants_quota_is_not_limited() {
        let bench = Bench::new()
            .for_logger()
            .stores(AddCheckInOutcome::Duplicate);
        let key = LOGGER.to_string();
        while bench.add.self_check_in_limiter.check(&key).is_ok() {}

        let answer = bench.add_as(LOGGER, full()).await;

        assert_eq!(answer, Ok((Role::Logger, AddOutcome::Duplicate)));
    }

    #[tokio::test]
    async fn a_self_check_in_is_written_from_the_profile_and_never_the_body() {
        let bench = Bench::new()
            .for_participant(vec![started()])
            .stores(AddCheckInOutcome::Duplicate);

        let answer = bench
            .add_as(
                STRANGER,
                AddCheckInRequest {
                    client_event_id: Some(Uuid::from_u128(78)),
                    staying: some("staying-for-comments"),
                    via: Some(ViaWire::Connection {
                        connection_id: CONNECTION,
                    }),
                    ..full()
                },
            )
            .await;

        assert_eq!(answer, Ok((Role::Participant, AddOutcome::Duplicate)));
        let written = bench.written();
        assert_eq!(
            written,
            WrittenAdd {
                session_id: SESSION,
                callsign: call("W2BCD"),
                check_in_id: written.check_in_id,
                client_event_id: Some(Uuid::from_u128(78)),
                signal_report: None,
                staying: StayingStatus::StayingForComments,
                name: parse_name("Profile Name").unwrap(),
                location: parse_location("Profile Town").unwrap(),
                grid: parse_grid("FN31").ok(),
                source: CheckInSource::SelfService,
                via: Some(Via::Connection(CONNECTION)),
                relayed_by: None,
                added_by_callsign: None,
                actor_id: Some(STRANGER),
                at_millis: NOW,
            }
        );
        assert_eq!(bench.quota_left(), BURST - 1);
    }

    #[tokio::test]
    async fn a_participant_already_checked_in_gets_the_loaded_row_and_is_charged() {
        let mut bench =
            Bench::new().for_participant(vec![started(), self_entry(2, "W2BCD", STRANGER)]);

        let answer = bench.add_as(STRANGER, full()).await;

        let expected = AddOutcome::AlreadyCheckedIn(Box::new(live_session()));
        assert_eq!(answer, Ok((Role::Participant, expected)));
        bench.assert_nothing_happened("already checked in");
        assert_eq!(bench.quota_left(), BURST - 1);
    }

    #[tokio::test]
    async fn an_entry_somebody_else_made_does_not_check_the_participant_in() {
        for other in [
            self_entry(2, "W2BCD", LOGGER),
            staff_entry(2, "W2BCD", STRANGER),
        ] {
            let bench = Bench::new()
                .for_participant(vec![started(), other])
                .stores(AddCheckInOutcome::Duplicate);

            let answer = bench.add_as(STRANGER, full()).await;

            assert_eq!(answer, Ok((Role::Participant, AddOutcome::Duplicate)));
            assert_eq!(bench.written().callsign, call("W2BCD"));
        }
    }

    #[tokio::test]
    async fn a_write_the_store_did_not_apply_publishes_and_fills_nothing() {
        for (outcome, expected) in [
            (
                AddCheckInOutcome::Duplicate,
                Ok((Role::Logger, AddOutcome::Duplicate)),
            ),
            (
                AddCheckInOutcome::NotLive,
                Err(SessionTransitionError::AlreadyClosed.into()),
            ),
            (
                AddCheckInOutcome::Missing,
                Err(AccessError::NotFound.into()),
            ),
            (
                AddCheckInOutcome::AccountBlocked,
                Err(AddCheckInError::Blocked),
            ),
        ] {
            let why = format!("{outcome:?}");
            let mut bench = Bench::new().for_logger().stores(outcome);

            assert_eq!(bench.add_as(LOGGER, full()).await, expected);

            assert_eq!(bench.ports.writes().len(), 1);
            bench.assert_nothing_followed(&why);
        }
    }

    #[tokio::test]
    async fn an_added_check_in_is_published_and_only_then_filled() {
        let mut bench = Bench::new().for_logger().stores_it();
        let sink = bench.sink.clone();
        let fills_at_publish = Arc::new(Mutex::new(None));
        let seen = fills_at_publish.clone();
        // The publish reads the log for the next station, and nothing else here does.
        bench.ports.watch(move |call| {
            if matches!(call, Call::EventsSince(..)) {
                *seen.lock().unwrap() = Some(sink.lock().unwrap().len());
            }
        });

        let answer = bench.add_as(LOGGER, full()).await;

        assert_eq!(answer, Ok((Role::Logger, AddOutcome::Added)));
        assert_eq!(queued(&mut bench.socket), ["event 2", "next 2"]);
        assert_eq!(*fills_at_publish.lock().unwrap(), Some(0));
        assert_eq!(
            *bench.sink.lock().unwrap(),
            [EnrichmentReport {
                check_in_id: bench.written().check_in_id,
                outcome: EnrichmentOutcome::NothingToFill,
            }]
        );
    }

    #[tokio::test]
    async fn a_self_check_in_that_is_added_is_published_and_filled_from_the_profile() {
        let mut bench = Bench::new().for_participant(vec![started()]).stores_it();

        let answer = bench
            .add_as(
                STRANGER,
                AddCheckInRequest {
                    callsign: "w5abc".to_owned(),
                    ..AddCheckInRequest::default()
                },
            )
            .await;

        assert_eq!(answer, Ok((Role::Participant, AddOutcome::Added)));
        assert_eq!(queued(&mut bench.socket), ["event 2", "next 2"]);
        assert_eq!(
            *bench.sink.lock().unwrap(),
            [EnrichmentReport {
                check_in_id: bench.written().check_in_id,
                outcome: EnrichmentOutcome::NothingToFill,
            }]
        );
    }

    #[tokio::test]
    async fn an_add_dropped_while_its_step_runs_is_still_published_and_filled() {
        let mut bench = Bench::new().for_logger().stores_it();
        let publishing = Arc::new(tokio::sync::Notify::new());
        let reached = publishing.clone();
        bench.ports.watch(move |call| {
            if matches!(call, Call::EventsSince(..)) {
                reached.notify_one();
            }
        });

        {
            let add = bench.add.add(SESSION, LOGGER, full());
            tokio::pin!(add);
            tokio::select! {
                biased;
                () = publishing.notified() => {}
                answer = &mut add => panic!("the add ended before its publish: {answer:?}"),
            }
        }
        settle().await;

        assert_eq!(queued(&mut bench.socket), ["event 2", "next 2"]);
        assert_eq!(
            bench.sink.lock().unwrap().len(),
            1,
            "the fill is part of the step"
        );
    }

    #[tokio::test]
    async fn a_step_that_panics_after_the_write_is_reported() {
        let mut bench = Bench::with_step(true)
            .for_logger()
            .stores(AddCheckInOutcome::Added(staff_entry(2, "W5ABC", LOGGER)));

        let answer = bench.add_as(LOGGER, full()).await;

        assert_eq!(answer, Err(PostCommitPanicked.into()));
        assert_eq!(bench.ports.writes().len(), 1, "the check-in stands");
        bench.assert_nothing_followed("the step panicked");
    }

    #[tokio::test]
    async fn a_failed_read_of_the_logger_and_a_failed_write_are_reported() {
        let mut unread = Bench::new();
        unread.ports.authorizes_as(Some(Role::Logger));
        unread.ports.accounts.push(Err(fault()));
        assert_eq!(unread.add_as(LOGGER, full()).await, Err(fault().into()));
        unread.assert_nothing_happened("the logger is unread");

        let mut unwritten = Bench::new().for_logger();
        unwritten.ports.adds.push(Err(fault()));
        assert_eq!(unwritten.add_as(LOGGER, full()).await, Err(fault().into()));
        unwritten.assert_nothing_followed("the write failed");
    }
}
