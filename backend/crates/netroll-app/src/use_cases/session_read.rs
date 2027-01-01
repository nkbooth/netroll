// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! What a session's summary is made from: its row, its folded log, and who
//! closed it. Reading comes first, so building the summary cannot fail. Also
//! what a socket that missed events catches up with.

use netroll_domain::event::{SessionEvent, SessionEventBody};
use netroll_domain::fold::{SessionState, replay};
use netroll_domain::ports::identity::AccountStore;
use netroll_domain::ports::live::{NetSessionRow, SessionEventStore};
use netroll_domain::ports::storage::StorageError;
use uuid::Uuid;

use crate::ws::hub::NextDelta;

/// A session as its log stood at one read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionRead {
    pub(crate) row: NetSessionRow,
    pub(crate) folded: SessionState,
    pub(crate) closed_by: Option<String>,
    pub(crate) closed_automatically: bool,
}

impl SessionRead {
    /// Reads the log of an already-loaded session, and who closed it.
    pub(crate) async fn load(
        session_events: &(dyn SessionEventStore + Send + Sync),
        accounts: &(dyn AccountStore + Send + Sync),
        row: NetSessionRow,
    ) -> Result<Self, StorageError> {
        let events = session_events.events_since(row.id, 0).await?;
        let closing = events
            .iter()
            .rev()
            .find(|event| matches!(event.body, SessionEventBody::SessionClosed));
        // No callsign while the session is not closed, for the actorless automatic
        // close, and for an account that no longer has one.
        let closed_by = match closing.and_then(|event| event.actor_id) {
            Some(actor) => account_callsign(accounts, actor).await?,
            None => None,
        };
        Ok(Self {
            folded: replay(&events, 0),
            closed_by,
            closed_automatically: closing.is_some_and(|event| event.actor_id.is_none()),
            row,
        })
    }
}

/// The callsign an account holds now: `None` when it has none or is gone.
pub(crate) async fn account_callsign(
    accounts: &(dyn AccountStore + Send + Sync),
    account_id: Uuid,
) -> Result<Option<String>, StorageError> {
    Ok(accounts
        .find_by_id(account_id)
        .await?
        .and_then(|account| account.callsign))
}

/// What a socket that missed events is sent: them, then the next station.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CatchUp {
    pub(crate) events: Vec<SessionEvent>,
    /// A failure here travels beside the events and not in place of them: the
    /// client still gets those before it is told.
    pub(crate) next: Result<NextDelta, StorageError>,
}

impl CatchUp {
    /// Reads every event past `after`, and the next station as of the last one.
    pub(crate) async fn load(
        session_events: &(dyn SessionEventStore + Send + Sync),
        session_id: Uuid,
        after: u64,
    ) -> Result<Self, StorageError> {
        let events = session_events.events_since(session_id, after).await?;
        let last = events.last().map_or(after, |event| event.seq);
        Ok(Self {
            events,
            next: next_at(session_events, session_id, last).await,
        })
    }
}

/// The next station as of `seq`, for a socket that caught up from Postgres
/// rather than the hub: a resume or a `Lagged` recovery. Folded only up to
/// `seq`, so the frame answers for exactly what this socket has sent.
pub(crate) async fn next_at(
    session_events: &(dyn SessionEventStore + Send + Sync),
    session_id: Uuid,
    seq: u64,
) -> Result<NextDelta, StorageError> {
    let log = session_events.events_since(session_id, 0).await?;
    let through: Vec<_> = log.into_iter().take_while(|e| e.seq <= seq).collect();
    Ok(NextDelta::at(&replay(&through, 0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::use_cases::fakes::{
        Call, ENTRY, LOGGER, Ports, SESSION, account, event, fault, live_session, staff_entry,
        started, unreadable,
    };

    async fn load(ports: &Ports) -> Result<SessionRead, StorageError> {
        SessionRead::load(ports, ports, live_session()).await
    }

    #[tokio::test]
    async fn an_open_session_reads_its_whole_log_and_no_account() {
        let ports = Ports::new();
        ports
            .logs
            .push(Ok(vec![started(), staff_entry(2, "W5ABC", LOGGER)]));

        let read = load(&ports).await.expect("the session reads");

        assert_eq!(read.row, live_session());
        assert_eq!(read.folded.last_seq, 2);
        assert_eq!(read.folded.roster.len(), 1);
        assert_eq!((read.closed_by, read.closed_automatically), (None, false));
        assert_eq!(ports.calls(), [Call::EventsSince(SESSION, 0)]);
    }

    #[tokio::test]
    async fn a_closed_session_names_its_closer() {
        let ports = Ports::new();
        let closing = event(2, Some(LOGGER), SessionEventBody::SessionClosed);
        ports.logs.push(Ok(vec![started(), closing]));
        ports.accounts.push(Ok(Some(account(LOGGER, "W3LOG"))));

        let read = load(&ports).await.expect("the session reads");

        assert_eq!(read.closed_by.as_deref(), Some("W3LOG"));
        assert!(!read.closed_automatically);
        assert_eq!(ports.calls()[1..], [Call::FindAccount(LOGGER)]);
    }

    #[tokio::test]
    async fn a_close_by_an_account_that_is_gone_is_not_an_automatic_close() {
        let ports = Ports::new();
        let closing = event(2, Some(LOGGER), SessionEventBody::SessionClosed);
        ports.logs.push(Ok(vec![started(), closing]));
        ports.accounts.push(Ok(None));

        let read = load(&ports).await.expect("the session reads");

        assert_eq!((read.closed_by, read.closed_automatically), (None, false));
    }

    #[tokio::test]
    async fn a_close_with_no_actor_is_automatic() {
        let ports = Ports::new();
        let closing = event(2, None, SessionEventBody::SessionClosed);
        ports.logs.push(Ok(vec![started(), closing]));

        let read = load(&ports).await.expect("the session reads");

        assert_eq!((read.closed_by, read.closed_automatically), (None, true));
    }

    #[tokio::test]
    async fn a_failure_of_either_read_is_reported() {
        let ports = Ports::new();
        ports.logs.push(Err(fault()));
        assert_eq!(load(&ports).await, Err(fault()));

        let closing = event(2, Some(LOGGER), SessionEventBody::SessionClosed);
        ports.logs.push(Ok(vec![started(), closing]));
        ports.accounts.push(Err(fault()));
        assert_eq!(load(&ports).await, Err(fault()));
    }

    #[tokio::test]
    async fn an_accounts_callsign_is_none_when_it_has_none_or_is_gone() {
        let ports = Ports::new();
        let mut nameless = account(LOGGER, "W3LOG");
        nameless.callsign = None;
        for stored in [Some(account(LOGGER, "W3LOG")), Some(nameless), None] {
            ports.accounts.push(Ok(stored));
        }

        assert_eq!(
            account_callsign(ports.as_ref(), LOGGER).await,
            Ok(Some("W3LOG".to_owned()))
        );
        assert_eq!(account_callsign(ports.as_ref(), LOGGER).await, Ok(None));
        assert_eq!(account_callsign(ports.as_ref(), LOGGER).await, Ok(None));
    }

    #[tokio::test]
    async fn a_catch_up_is_the_events_past_the_cursor_and_the_next_station_after_them() {
        let ports = Ports::new();
        let entry = staff_entry(2, "W5ABC", LOGGER);
        // The second read finds one event more than the first: it is past what
        // the client is sent, so the next station may not answer for it.
        let later = event(3, Some(LOGGER), SessionEventBody::SessionClosed);
        ports.logs.push(Ok(vec![entry.clone()]));
        ports
            .logs
            .push(Ok(vec![started(), entry.clone(), later.clone()]));

        let caught_up = CatchUp::load(ports.as_ref(), SESSION, 1)
            .await
            .expect("both reads answer");

        assert_eq!(caught_up.events, [entry]);
        let next = caught_up.next.expect("the next station reads");
        assert_eq!((next.seq, next.next), (2, Some(ENTRY)));
        assert_eq!(
            ports.calls(),
            [Call::EventsSince(SESSION, 1), Call::EventsSince(SESSION, 0)]
        );
    }

    #[tokio::test]
    async fn a_client_that_missed_nothing_is_sent_the_next_station_at_its_cursor() {
        let ports = Ports::new();
        ports.logs.push(Ok(Vec::new()));
        ports
            .logs
            .push(Ok(vec![started(), staff_entry(2, "W5ABC", LOGGER)]));

        let caught_up = CatchUp::load(ports.as_ref(), SESSION, 2)
            .await
            .expect("both reads answer");

        assert_eq!(caught_up.events, []);
        assert_eq!(caught_up.next.map(|next| next.seq), Ok(2));
    }

    #[tokio::test]
    async fn events_already_read_survive_a_next_station_that_cannot_be() {
        for failure in [fault(), unreadable()] {
            let ports = Ports::new();
            let entry = staff_entry(2, "W5ABC", LOGGER);
            ports.logs.push(Ok(vec![entry.clone()]));
            ports.logs.push(Err(failure));

            let caught_up = CatchUp::load(ports.as_ref(), SESSION, 1).await;

            assert_eq!(
                caught_up,
                Ok(CatchUp {
                    events: vec![entry],
                    next: Err(failure),
                })
            );
        }
    }

    #[tokio::test]
    async fn a_catch_up_whose_events_cannot_be_read_fails_as_a_whole() {
        let ports = Ports::new();
        ports.logs.push(Err(unreadable()));

        let caught_up = CatchUp::load(ports.as_ref(), SESSION, 1).await;

        assert_eq!(caught_up, Err(unreadable()));
        assert_eq!(ports.calls(), [Call::EventsSince(SESSION, 1)]);
    }
}
