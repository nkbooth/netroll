// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! What an owner socket reads and keeps: its opening, its recovery, the periodic
//! re-check of who it serves, and what it gives up when it ends. The sending is the
//! socket's, but for the lock frames `disconnect` hands to the hub.

use std::sync::Arc;

use netroll_domain::authz::{Capability, Role};
use netroll_domain::ports::Clock;
use netroll_domain::ports::identity::AccountStore;
use netroll_domain::ports::live::SessionEventStore;
use netroll_domain::ports::storage::StorageError;
use uuid::Uuid;

use super::session_access::{AccessError, SessionAccess};
use super::session_read::{CatchUp, SessionRead};
use crate::ws::hub::{LockDelta, SessionHub, SessionSubscription};
use crate::ws::locks::SessionLocks;
use crate::ws::presence::SessionPresence;

/// One account's open socket on one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Attendance {
    pub(crate) session_id: Uuid,
    pub(crate) account_id: Uuid,
    /// Whether every read of the open answered. Only then does this socket feed its
    /// account's presence, and owe it a departure.
    pub(crate) opened: bool,
}

/// What a socket opens with.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    /// The whole session, for a client that holds nothing yet.
    Snapshot {
        read: Box<SessionRead>,
        role: Role,
        attendance: Attendance,
    },
    /// What a resuming client missed.
    Replay {
        catch_up: CatchUp,
        attendance: Attendance,
    },
    /// A reconnect would meet the same answer, so the client must be told.
    Refused(OpenRefusal),
    /// The session or the authority went, or a read failed. The client recovers by
    /// reconnecting. Holds the failure when there is one to log.
    Gone(Option<StorageError>),
}

/// Why an open can never succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenRefusal {
    /// The stored log is too old for this version to read.
    Unreadable,
    /// The client's cursor is past the session's last event.
    CursorAhead,
}

/// Why an open socket must end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Eviction {
    /// The account was disabled.
    Disabled,
    /// The account may no longer view the console.
    AccessLost,
    /// The session no longer exists.
    SessionGone,
}

/// What a re-check found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Recheck {
    pub(crate) evict: Option<Eviction>,
    /// Reads that failed, to log. None of them evicts.
    pub(crate) failures: Vec<StorageError>,
}

/// Serves one session's owner sockets.
#[derive(Clone)]
pub(crate) struct OwnerSocket {
    pub(crate) access: SessionAccess,
    pub(crate) accounts: Arc<dyn AccountStore + Send + Sync>,
    pub(crate) session_events: Arc<dyn SessionEventStore + Send + Sync>,
    pub(crate) hub: Arc<SessionHub>,
    pub(crate) session_locks: Arc<SessionLocks>,
    pub(crate) session_presence: Arc<SessionPresence>,
    pub(crate) clock: Arc<dyn Clock + Send + Sync>,
}

impl OwnerSocket {
    /// Opens a socket at `since`: 0 for a client that holds nothing, else the last
    /// event it folded.
    ///
    /// The correctness core: subscribe BEFORE the first read, so an event committed
    /// while the open reads is captured in the channel buffer, leaving no gap. The
    /// caller drops the boundary duplicate by its seq.
    pub(crate) async fn open(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        since: u64,
    ) -> (SessionSubscription, Opening) {
        let subscription = self.hub.subscribe(session_id);
        let opened = if since == 0 {
            self.snapshot(session_id, account_id).await
        } else {
            self.replay(session_id, account_id, since).await
        };
        (subscription, opened.unwrap_or_else(|ended| ended))
    }

    // The viewer's OWN role is resolved alongside the row, so the snapshot carries
    // `viewerRole` exactly as `get_session` does, and the console reads the same
    // field over either transport. `Err` is an opening that did not come about.
    async fn snapshot(&self, session_id: Uuid, account_id: Uuid) -> Result<Opening, Opening> {
        let (row, role) = self
            .access
            .authorize_session_role(session_id, account_id, Capability::ViewConsole)
            .await
            .map_err(|refusal| match refusal {
                // A vanished session or lost authority closes quietly and the client
                // recovers from Postgres.
                AccessError::NotFound | AccessError::Forbidden => Opening::Gone(None),
                AccessError::Storage(error) => Opening::Gone(loggable(error)),
            })?;
        let read = SessionRead::load(self.session_events.as_ref(), self.accounts.as_ref(), row)
            .await
            .map_err(refused_or_gone)?;
        let attendance = self.attend(session_id, account_id, true);
        Ok(Opening::Snapshot {
            read: Box::new(read),
            role,
            attendance,
        })
    }

    async fn replay(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        since: u64,
    ) -> Result<Opening, Opening> {
        let row = match self.access.find(session_id).await {
            Ok(row) => row,
            // The owner upgrade authorizes first and reads this same row, so an
            // unreplayable log has already answered 410 before the socket exists,
            // unless it became so in between. Guarded anyway — the authorization
            // order is not something this function can see, and the failure it
            // prevents is a console reconnecting forever against a log that will
            // never load.
            Err(AccessError::Storage(error)) => return Err(refused_or_gone(error)),
            // Vanished between authz and now.
            Err(AccessError::NotFound | AccessError::Forbidden) => {
                return Err(Opening::Gone(None));
            }
        };
        // Validate the client's cursor BEFORE trusting it. A `since` beyond the
        // session's true latest seq — a stale cursor, one copied from another
        // session's numbering, or a client bug — makes `events_since` legitimately
        // return zero rows and pins the socket's cursor at an unreachable high-water
        // mark, so the live loop's filter never passes again and the connection is
        // stranded open-but-mute for its whole lifetime with no error and no signal
        // to reconnect. Reject it explicitly instead of hanging.
        if since > row.last_seq as u64 {
            return Err(Opening::Refused(OpenRefusal::CursorAhead));
        }
        let catch_up = CatchUp::load(self.session_events.as_ref(), session_id, since)
            .await
            .map_err(refused_or_gone)?;
        let attendance = self.attend(session_id, account_id, catch_up.next.is_ok());
        Ok(Opening::Replay {
            catch_up,
            attendance,
        })
    }

    // Every console is present for its own account, whoever has control: one that
    // takes over is then present before the takeover commits, so a sweep that finds
    // it in control finds it present. The arrival is a beat too, so a just-reconnected
    // NCS is immediately fresh, which drives the presence-driven resume. ONLY after
    // every fallible read has answered: one recorded ahead of an exit that skips the
    // cleanup is never departed, and outlives the account's last console.
    fn attend(&self, session_id: Uuid, account_id: Uuid, opened: bool) -> Attendance {
        if opened {
            self.session_presence
                .arrive(session_id, account_id, self.clock.now_epoch_millis());
        }
        Attendance {
            session_id,
            account_id,
            opened,
        }
    }

    /// Reads what a socket that fell behind missed: Postgres is the ordering
    /// authority, and a missed notification never drops the connection.
    pub(crate) async fn recover(
        &self,
        session_id: Uuid,
        after: u64,
    ) -> Result<CatchUp, StorageError> {
        CatchUp::load(self.session_events.as_ref(), session_id, after).await
    }

    /// Checks that the account may still hold this socket.
    ///
    /// The checks ran once at upgrade, but this connection can outlive a disable,
    /// an ownership change or a role revocation for as long as it stays open. Only a
    /// DEFINITIVE answer evicts; a transient DB error is inconclusive and must not
    /// disconnect a legitimate viewer.
    pub(crate) async fn recheck(&self, attendance: &Attendance) -> Recheck {
        let Attendance {
            session_id,
            account_id,
            opened: _,
        } = *attendance;
        let mut failures = Vec::new();
        // `require_session` gates only the initial upgrade, and the bulk session
        // revocation cannot reach an already-open socket that captured its account
        // first. Checked BEFORE the role so a disabled staff account is evicted even
        // with its grant untouched.
        match self.accounts.is_disabled(account_id).await {
            Ok(true) => {
                return Recheck {
                    evict: Some(Eviction::Disabled),
                    failures,
                };
            }
            Ok(false) => {}
            Err(error) => failures.push(error),
        }
        let access = self
            .access
            .authorize_session_role(session_id, account_id, Capability::ViewConsole)
            .await;
        let evict = match access {
            Ok(_) => None,
            Err(AccessError::Forbidden) => Some(Eviction::AccessLost),
            Err(AccessError::NotFound) => Some(Eviction::SessionGone),
            Err(AccessError::Storage(error)) => {
                failures.extend(loggable(error));
                None
            }
        };
        Recheck { evict, failures }
    }

    /// Refreshes this account's heartbeat.
    pub(crate) fn beat(&self, attendance: &Attendance) {
        if attendance.opened {
            self.session_presence.heartbeat(
                attendance.session_id,
                attendance.account_id,
                self.clock.now_epoch_millis(),
            );
        }
    }

    /// Ends a socket whose opening could not be sent. The account stays present while
    /// it has another console open. Keeps the soft-locks: a socket that was never live
    /// took none, so they are another tab's.
    pub(crate) fn leave(&self, attendance: &Attendance) {
        if attendance.opened {
            self.session_presence
                .depart(attendance.session_id, attendance.account_id);
        }
    }

    /// Ends a socket that was live: gives up presence as [`Self::leave`] does, and
    /// releases EVERY soft-lock this operator held, broadcasting a holder-null
    /// `lock` frame per freed entry so a competing operator can edit at once rather
    /// than waiting out the TTL, which remains the backstop for an unobserved drop.
    pub(crate) fn disconnect(&self, attendance: &Attendance) {
        self.leave(attendance);
        let freed = self
            .session_locks
            .release_all_for_holder(attendance.session_id, attendance.account_id);
        for check_in_id in freed {
            self.hub.publish_lock(
                attendance.session_id,
                LockDelta {
                    check_in_id,
                    holder_callsign: None,
                    expires_at_millis: None,
                },
            );
        }
    }
}

// A failed read ends an open quietly, because the client recovers by reconnecting.
// A log that can never be read is the exception: it is refused by name.
fn refused_or_gone(error: StorageError) -> Opening {
    if error.is_unreplayable() {
        Opening::Refused(OpenRefusal::Unreadable)
    } else {
        Opening::Gone(Some(error))
    }
}

// The upgrade answers 410 for a session that can no longer be read, so a log line
// here for each socket and each tick would only repeat it.
fn loggable(error: StorageError) -> Option<StorageError> {
    (!error.is_unreplayable()).then_some(error)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use netroll_domain::event::{SessionEvent, SessionEventBody};
    use netroll_domain::net::NetDefinition;
    use netroll_domain::ports::live::NetSessionRow;

    use super::*;
    use crate::use_cases::fakes::{
        Call, ENTRY, LOGGER, NOW, OWNER, Ports, SESSION, STRANGER, definition, event, fault,
        live_session, queued, settle, staff_entry, started, unreadable,
    };
    use crate::ws::hub::HubMessage;

    // A beat from another socket, which no failed open may touch.
    const EARLIER: u64 = 5;
    const OTHER_ENTRY: Uuid = Uuid::from_u128(5);

    struct Bench {
        ports: Arc<Ports>,
        socket: OwnerSocket,
    }

    impl Bench {
        fn new() -> Self {
            let ports = Ports::new();
            let socket = OwnerSocket {
                access: ports.access(),
                accounts: ports.clone(),
                session_events: ports.clone(),
                hub: Arc::new(SessionHub::new()),
                session_locks: Arc::new(SessionLocks::new()),
                session_presence: Arc::new(SessionPresence::new()),
                clock: ports.clone(),
            };
            Self { ports, socket }
        }

        // Every read of a fresh connect answers.
        fn opens(granted: Option<Role>) -> Self {
            let bench = Self::new();
            bench.scripts_an_open(granted);
            bench
        }

        fn scripts_an_open(&self, granted: Option<Role>) {
            self.ports.authorizes_as(granted);
            self.ports.logs.push(Ok(log()));
        }

        // Every read of a resume from 1 answers.
        fn resumes() -> Self {
            let bench = Self::new();
            bench.scripts_a_resume();
            bench
        }

        fn scripts_a_resume(&self) {
            self.ports.sessions.push(Ok(Some(live_session())));
            self.ports.logs.push(Ok(log().split_off(1)));
            self.ports.logs.push(Ok(log()));
        }

        async fn open(&self, account_id: Uuid, since: u64) -> Opening {
            self.socket.open(SESSION, account_id, since).await.1
        }

        fn last_seen(&self, account_id: Uuid) -> Option<u64> {
            self.socket.session_presence.last_seen(SESSION, account_id)
        }

        fn beat_elsewhere(&self, account_id: Uuid) {
            self.socket
                .session_presence
                .heartbeat(SESSION, account_id, EARLIER);
        }

        fn lock(&self, check_in_id: Uuid, account_id: Uuid) {
            self.socket
                .session_locks
                .acquire(SESSION, check_in_id, account_id, "W1AW", NOW);
        }

        fn holds(&self, check_in_id: Uuid) -> Option<Uuid> {
            self.socket
                .session_locks
                .holder(SESSION, check_in_id, NOW)
                .map(|(holder, _)| holder)
        }
    }

    fn log() -> Vec<SessionEvent> {
        vec![started(), staff_entry(2, "W5ABC", LOGGER)]
    }

    fn closed() -> SessionEvent {
        event(3, Some(LOGGER), SessionEventBody::SessionClosed)
    }

    fn attending(account_id: Uuid, opened: bool) -> Attendance {
        Attendance {
            session_id: SESSION,
            account_id,
            opened,
        }
    }

    fn attendance_of(opening: Opening) -> Attendance {
        match opening {
            Opening::Snapshot { attendance, .. } | Opening::Replay { attendance, .. } => attendance,
            other => panic!("not opened: {other:?}"),
        }
    }

    #[tokio::test]
    async fn what_is_published_while_the_open_reads_is_in_the_subscription() {
        for (bench, since) in [(Bench::opens(None), 0), (Bench::resumes(), 1)] {
            let hub = bench.socket.hub.clone();
            bench.ports.watch(move |call| {
                if matches!(call, Call::FindSession(_)) {
                    hub.publish_lock(
                        SESSION,
                        LockDelta {
                            check_in_id: ENTRY,
                            holder_callsign: None,
                            expires_at_millis: None,
                        },
                    );
                }
            });

            let (mut subscription, _opening) = bench.socket.open(SESSION, OWNER, since).await;

            assert_eq!(
                queued(&mut subscription),
                [format!("lock {ENTRY}")],
                "since {since}"
            );
        }
    }

    #[tokio::test]
    async fn a_fresh_open_is_the_session_as_read_and_the_viewers_role() {
        for (account_id, granted, role) in [
            (OWNER, None, Role::Owner),
            (LOGGER, Some(Role::Logger), Role::Logger),
        ] {
            let bench = Bench::opens(granted);

            let opening = bench.open(account_id, 0).await;

            let Opening::Snapshot {
                read,
                role: seen_as,
                attendance,
            } = opening
            else {
                panic!("not a snapshot: {opening:?}");
            };
            assert_eq!(read.row, live_session());
            assert_eq!((read.folded.last_seq, read.folded.roster.len()), (2, 1));
            assert_eq!(seen_as, role);
            assert_eq!(attendance, attending(account_id, true));
            assert_eq!(bench.last_seen(account_id), Some(NOW));
        }
    }

    #[tokio::test]
    async fn a_resume_is_what_was_missed_and_the_next_station() {
        for account_id in [OWNER, LOGGER] {
            let bench = Bench::resumes();

            let opening = bench.open(account_id, 1).await;

            let Opening::Replay {
                catch_up,
                attendance,
            } = opening
            else {
                panic!("not a replay: {opening:?}");
            };
            assert_eq!(catch_up.events, log()[1..]);
            let next = catch_up.next.expect("the next station reads");
            assert_eq!((next.seq, next.next), (2, Some(ENTRY)));
            assert_eq!(attendance, attending(account_id, true));
            assert_eq!(bench.last_seen(account_id), Some(NOW));
            assert_eq!(
                bench.ports.calls(),
                [
                    Call::FindSession(SESSION),
                    Call::EventsSince(SESSION, 1),
                    Call::EventsSince(SESSION, 0)
                ]
            );
        }
    }

    #[tokio::test]
    async fn every_console_that_opened_feeds_presence_for_its_own_account() {
        let handed_over = || NetSessionRow {
            active_ncs_account_id: Some(LOGGER),
            ..live_session()
        };
        for since in [0, 1] {
            for (account_id, granted, other) in [
                (OWNER, None, LOGGER),
                (LOGGER, Some(Role::NetControl), OWNER),
            ] {
                let bench = Bench::new();
                if since == 0 {
                    bench.ports.authorizes(handed_over(), granted);
                } else {
                    bench.ports.sessions.push(Ok(Some(handed_over())));
                    bench.ports.logs.push(Ok(log().split_off(1)));
                }
                bench.ports.logs.push(Ok(log()));

                let attendance = attendance_of(bench.open(account_id, since).await);

                assert_eq!(attendance, attending(account_id, true), "since {since}");
                assert_eq!(bench.last_seen(account_id), Some(NOW));
                assert_eq!(bench.last_seen(other), None);
            }
        }
    }

    #[tokio::test]
    async fn net_controls_heartbeat_waits_for_every_read() {
        for (bench, since, reads) in [(Bench::opens(None), 0, 4), (Bench::resumes(), 1, 3)] {
            let presence = bench.socket.session_presence.clone();
            let during_reads = Arc::new(Mutex::new(Vec::new()));
            let seen = during_reads.clone();
            bench.ports.watch(move |_| {
                seen.lock()
                    .unwrap()
                    .push(presence.last_seen(SESSION, OWNER));
            });

            bench.open(OWNER, since).await;

            assert_eq!(*during_reads.lock().unwrap(), vec![None; reads]);
            assert_eq!(bench.last_seen(OWNER), Some(NOW), "since {since}");
        }
    }

    #[tokio::test]
    async fn a_fresh_open_that_fails_says_how_and_leaves_presence_alone() {
        type Arrange = fn(&Ports);
        let cases: [(&str, Arrange, Opening); 9] = [
            (
                "the session is gone",
                |ports| ports.sessions.push(Ok(None)),
                Opening::Gone(None),
            ),
            (
                "the row fails",
                |ports| ports.sessions.push(Err(fault())),
                Opening::Gone(Some(fault())),
            ),
            (
                "the row is unreadable",
                |ports| ports.sessions.push(Err(unreadable())),
                Opening::Gone(None),
            ),
            (
                "the net fails",
                |ports| {
                    ports.sessions.push(Ok(Some(live_session())));
                    ports.definitions.push(Err(fault()));
                },
                Opening::Gone(Some(fault())),
            ),
            (
                "the grant fails",
                |ports| {
                    ports.sessions.push(Ok(Some(live_session())));
                    ports.definitions.push(Ok(Some(definition())));
                    ports.roles.push(Err(fault()));
                },
                Opening::Gone(Some(fault())),
            ),
            (
                "the log fails",
                |ports| {
                    ports.authorizes_as(None);
                    ports.logs.push(Err(fault()));
                },
                Opening::Gone(Some(fault())),
            ),
            (
                "the log is unreadable",
                |ports| {
                    ports.authorizes_as(None);
                    ports.logs.push(Err(unreadable()));
                },
                Opening::Refused(OpenRefusal::Unreadable),
            ),
            (
                "the closer fails",
                |ports| {
                    ports.authorizes_as(None);
                    ports.logs.push(Ok(vec![started(), closed()]));
                    ports.accounts.push(Err(fault()));
                },
                Opening::Gone(Some(fault())),
            ),
            (
                "the closer is unreadable",
                |ports| {
                    ports.authorizes_as(None);
                    ports.logs.push(Ok(vec![started(), closed()]));
                    ports.accounts.push(Err(unreadable()));
                },
                Opening::Refused(OpenRefusal::Unreadable),
            ),
        ];
        for (case, arrange, expected) in cases {
            for earlier in [None, Some(EARLIER)] {
                let bench = Bench::new();
                arrange(&bench.ports);
                if earlier.is_some() {
                    bench.beat_elsewhere(OWNER);
                }

                assert_eq!(bench.open(OWNER, 0).await, expected, "{case}");
                assert_eq!(bench.last_seen(OWNER), earlier, "{case}");
            }
        }
    }

    #[tokio::test]
    async fn an_account_that_may_not_view_the_session_opens_nothing() {
        let bench = Bench::new();
        bench.ports.authorizes_as(None);

        // No log is scripted, so reading one fails the test.
        assert_eq!(bench.open(STRANGER, 0).await, Opening::Gone(None));
    }

    #[tokio::test]
    async fn a_resume_that_fails_says_how_and_leaves_presence_alone() {
        type Arrange = fn(&Ports);
        let cases: [(&str, u64, Arrange, Opening); 7] = [
            (
                "the session is gone",
                1,
                |ports| ports.sessions.push(Ok(None)),
                Opening::Gone(None),
            ),
            (
                "the row fails",
                1,
                |ports| ports.sessions.push(Err(fault())),
                Opening::Gone(Some(fault())),
            ),
            (
                "the row is unreadable",
                1,
                |ports| ports.sessions.push(Err(unreadable())),
                Opening::Refused(OpenRefusal::Unreadable),
            ),
            (
                "the cursor is one past the end",
                live_session().last_seq as u64 + 1,
                |ports| ports.sessions.push(Ok(Some(live_session()))),
                Opening::Refused(OpenRefusal::CursorAhead),
            ),
            (
                "the replay fails",
                1,
                |ports| {
                    ports.sessions.push(Ok(Some(live_session())));
                    ports.logs.push(Err(fault()));
                },
                Opening::Gone(Some(fault())),
            ),
            (
                "the replay is unreadable",
                1,
                |ports| {
                    ports.sessions.push(Ok(Some(live_session())));
                    ports.logs.push(Err(unreadable()));
                },
                Opening::Refused(OpenRefusal::Unreadable),
            ),
            (
                "the next station fails",
                1,
                |ports| {
                    ports.sessions.push(Ok(Some(live_session())));
                    ports.logs.push(Ok(log().split_off(1)));
                    ports.logs.push(Err(unreadable()));
                },
                Opening::Replay {
                    catch_up: CatchUp {
                        events: log().split_off(1),
                        next: Err(unreadable()),
                    },
                    attendance: attending(OWNER, false),
                },
            ),
        ];
        for (case, since, arrange, expected) in cases {
            for earlier in [None, Some(EARLIER)] {
                let bench = Bench::new();
                arrange(&bench.ports);
                if earlier.is_some() {
                    bench.beat_elsewhere(OWNER);
                }

                assert_eq!(bench.open(OWNER, since).await, expected, "{case}");
                assert_eq!(bench.last_seen(OWNER), earlier, "{case}");
            }
        }
    }

    #[tokio::test]
    async fn a_resume_from_the_last_event_is_accepted() {
        let bench = Bench::new();
        let row = live_session();
        let last = row.last_seq as u64;
        bench.ports.sessions.push(Ok(Some(row)));
        bench.ports.logs.push(Ok(Vec::new()));
        bench.ports.logs.push(Ok(log()));

        let opening = bench.open(OWNER, last).await;

        assert!(matches!(opening, Opening::Replay { .. }), "{opening:?}");
    }

    #[tokio::test]
    async fn a_socket_that_fell_behind_is_caught_up_from_where_it_was() {
        let bench = Bench::new();
        bench.ports.logs.push(Ok(log().split_off(1)));
        bench.ports.logs.push(Err(fault()));

        let caught_up = bench.socket.recover(SESSION, 1).await;

        assert_eq!(
            caught_up,
            Ok(CatchUp {
                events: log().split_off(1),
                next: Err(fault()),
            })
        );
        assert_eq!(bench.ports.calls()[0], Call::EventsSince(SESSION, 1));

        bench.ports.logs.push(Err(unreadable()));
        assert_eq!(bench.socket.recover(SESSION, 1).await, Err(unreadable()));
    }

    #[tokio::test]
    async fn a_recheck_evicts_only_on_a_definite_answer() {
        struct Case {
            why: &'static str,
            account_id: Uuid,
            disabled: Result<bool, StorageError>,
            session: Result<Option<NetSessionRow>, StorageError>,
            net: Result<Option<NetDefinition>, StorageError>,
            granted: Result<Option<Role>, StorageError>,
            evict: Option<Eviction>,
            failures: Vec<StorageError>,
        }
        let still_logger = || Case {
            why: "nothing changed",
            account_id: LOGGER,
            disabled: Ok(false),
            session: Ok(Some(live_session())),
            net: Ok(Some(definition())),
            granted: Ok(Some(Role::Logger)),
            evict: None,
            failures: Vec::new(),
        };
        let cases = [
            still_logger(),
            Case {
                why: "the owner needs no grant",
                account_id: OWNER,
                granted: Ok(None),
                ..still_logger()
            },
            Case {
                why: "the grant was revoked",
                granted: Ok(None),
                evict: Some(Eviction::AccessLost),
                ..still_logger()
            },
            Case {
                why: "the session is gone",
                session: Ok(None),
                evict: Some(Eviction::SessionGone),
                ..still_logger()
            },
            Case {
                why: "the disabled read fails",
                disabled: Err(fault()),
                failures: vec![fault()],
                ..still_logger()
            },
            Case {
                why: "the disabled read fails and the grant was revoked",
                disabled: Err(fault()),
                granted: Ok(None),
                evict: Some(Eviction::AccessLost),
                failures: vec![fault()],
                ..still_logger()
            },
            Case {
                why: "the row fails",
                session: Err(fault()),
                failures: vec![fault()],
                ..still_logger()
            },
            Case {
                why: "the net fails",
                net: Err(fault()),
                failures: vec![fault()],
                ..still_logger()
            },
            Case {
                why: "the grant fails",
                granted: Err(fault()),
                failures: vec![fault()],
                ..still_logger()
            },
            Case {
                why: "both reads fail",
                disabled: Err(fault()),
                session: Err(fault()),
                failures: vec![fault(), fault()],
                ..still_logger()
            },
            Case {
                why: "an unreadable row is not logged",
                session: Err(unreadable()),
                ..still_logger()
            },
            Case {
                why: "nor an unreadable grant",
                granted: Err(unreadable()),
                ..still_logger()
            },
            Case {
                why: "an unreadable account is",
                disabled: Err(unreadable()),
                failures: vec![unreadable()],
                ..still_logger()
            },
        ];
        for case in cases {
            let bench = Bench::new();
            bench.ports.disabled.push(case.disabled);
            bench.ports.sessions.push(case.session);
            bench.ports.definitions.push(case.net);
            bench.ports.roles.push(case.granted);

            let found = bench
                .socket
                .recheck(&attending(case.account_id, true))
                .await;

            let expected = Recheck {
                evict: case.evict,
                failures: case.failures,
            };
            assert_eq!(found, expected, "{}", case.why);
            assert_eq!(
                bench.ports.calls()[..2],
                [
                    Call::IsDisabled(case.account_id),
                    Call::FindSession(SESSION)
                ]
            );
        }
    }

    #[tokio::test]
    async fn a_disabled_account_is_evicted_before_its_role_is_read() {
        let bench = Bench::new();
        bench.ports.disabled.push(Ok(true));

        let found = bench.socket.recheck(&attending(LOGGER, false)).await;

        assert_eq!(
            found,
            Recheck {
                evict: Some(Eviction::Disabled),
                failures: Vec::new(),
            }
        );
        assert_eq!(bench.ports.calls(), [Call::IsDisabled(LOGGER)]);
    }

    #[tokio::test]
    async fn an_account_stays_present_until_its_last_console_ends() {
        type End = fn(&OwnerSocket, &Attendance);
        for (how, end) in [
            ("leave", OwnerSocket::leave as End),
            ("disconnect", OwnerSocket::disconnect),
        ] {
            for since in [0, 1] {
                let bench = Bench::opens(None);
                let first = attendance_of(bench.open(OWNER, 0).await);
                if since == 0 {
                    bench.scripts_an_open(None);
                } else {
                    bench.scripts_a_resume();
                }
                let second = attendance_of(bench.open(OWNER, since).await);
                // A beat is not one more console.
                bench.socket.beat(&first);
                bench.beat_elsewhere(OWNER);

                end(&bench.socket, &first);
                assert_eq!(
                    bench.last_seen(OWNER),
                    Some(EARLIER),
                    "{how}, since {since}: only the console still open earns the next beat"
                );

                end(&bench.socket, &second);
                assert_eq!(bench.last_seen(OWNER), None, "{how}, since {since}");
            }
        }
    }

    #[tokio::test]
    async fn a_failed_opening_neither_adds_a_console_nor_takes_one_away() {
        let bench = Bench::opens(None);
        let console = attendance_of(bench.open(OWNER, 0).await);
        bench.ports.sessions.push(Ok(Some(live_session())));
        bench.ports.logs.push(Ok(log().split_off(1)));
        bench.ports.logs.push(Err(unreadable()));

        let failed = attendance_of(bench.open(OWNER, 1).await);
        bench.socket.leave(&failed);
        assert_eq!(bench.last_seen(OWNER), Some(NOW), "the console is open");

        bench.socket.leave(&console);
        assert_eq!(bench.last_seen(OWNER), None, "nothing else is");
    }

    #[test]
    fn a_beat_counts_only_from_a_socket_that_opened() {
        let bench = Bench::new();
        bench.beat_elsewhere(OWNER);

        bench.socket.beat(&attending(OWNER, false));
        assert_eq!(bench.last_seen(OWNER), Some(EARLIER));

        bench.socket.beat(&attending(OWNER, true));
        assert_eq!(bench.last_seen(OWNER), Some(NOW));
    }

    #[tokio::test]
    async fn leaving_before_the_socket_was_live_clears_presence_and_keeps_the_locks() {
        let bench = Bench::new();
        let mut console = bench.socket.hub.subscribe(SESSION);
        bench.beat_elsewhere(OWNER);
        bench.lock(ENTRY, OWNER);

        bench.socket.leave(&attending(OWNER, false));
        assert_eq!(bench.last_seen(OWNER), Some(EARLIER), "not this socket's");

        bench.socket.leave(&attending(OWNER, true));
        assert_eq!(bench.last_seen(OWNER), None);
        assert_eq!(bench.holds(ENTRY), Some(OWNER));
        settle().await;
        assert_eq!(queued(&mut console), Vec::<String>::new());
    }

    #[test]
    fn disconnecting_clears_presence_and_frees_each_lock_with_a_frame() {
        for opened in [true, false] {
            let bench = Bench::new();
            let mut console = bench.socket.hub.subscribe(SESSION);
            bench.beat_elsewhere(OWNER);
            bench.lock(ENTRY, OWNER);
            bench.lock(OTHER_ENTRY, OWNER);
            bench.lock(SESSION, LOGGER);

            bench.socket.disconnect(&attending(OWNER, opened));

            let left = (!opened).then_some(EARLIER);
            assert_eq!(bench.last_seen(OWNER), left);
            assert_eq!((bench.holds(ENTRY), bench.holds(OTHER_ENTRY)), (None, None));
            assert_eq!(bench.holds(SESSION), Some(LOGGER), "another account's");
            let mut freed = Vec::new();
            while let Ok(HubMessage::Lock(delta)) = console.try_recv() {
                assert_eq!(
                    (delta.holder_callsign, delta.expires_at_millis),
                    (None, None)
                );
                freed.push(delta.check_in_id);
            }
            freed.sort();
            assert_eq!(freed, [ENTRY, OTHER_ENTRY]);
        }
    }
}
