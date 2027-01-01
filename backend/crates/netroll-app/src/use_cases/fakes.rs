// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Scripted ports for the use-case tests. A fake answers what its test queued and
//! records what it was asked. It holds no rule of the store it stands in for, so
//! a test can show what a use case does with an answer, not that the answer is right.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use netroll_domain::admin::PageCursor;
use netroll_domain::audit::AuditEntry;
use netroll_domain::authz::Role;
use netroll_domain::callsign::{Callsign, parse_callsign};
use netroll_domain::check_in::{
    CheckInSource, Location, Name, Note, Precedence, SignalReport, StayingStatus, TrafficCount,
    parse_location, parse_name, parse_note, parse_signal_report, parse_traffic_count,
};
use netroll_domain::event::{SessionEvent, SessionEventBody};
use netroll_domain::fold::{ControlState, RosterOrderMode, SessionLifecycle};
use netroll_domain::model::account::{Account, ProfileFields};
use netroll_domain::net::NetDefinition;
use netroll_domain::net::connection::{
    NetConnectionSet, RawNetConnection, Via, parse_connection_set,
};
use netroll_domain::net::enums::{NetCategory, NetType, Visibility};
use netroll_domain::net::validation::NetDefinitionFields;
use netroll_domain::ports::Clock;
use netroll_domain::ports::identity::{
    AccountStore, DisableOutcome, ReenableOutcome, SetCallsignOutcome, SoftDeleteOutcome,
};
use netroll_domain::ports::live::*;
use netroll_domain::ports::nets::{AddOwnerOutcome, NetDefinitionStore, RemoveOwnerOutcome};
use netroll_domain::ports::storage::{Page, StorageError, StorageFault, StorageFuture};
use netroll_domain::profile::{Grid, parse_grid};
use netroll_domain::roll_call::RollCallCommand;
use uuid::Uuid;

use super::session_access::SessionAccess;
use crate::ws::hub::{HubMessage, SessionSubscription};

/// The session every test acts on.
pub(crate) const SESSION: Uuid = Uuid::from_u128(1);
/// The net it was started from.
pub(crate) const DEFINITION: Uuid = Uuid::from_u128(2);
/// The one connection in its snapshot.
pub(crate) const CONNECTION: Uuid = Uuid::from_u128(3);
/// The roster entry an edit names.
pub(crate) const ENTRY: Uuid = Uuid::from_u128(4);
/// The net's owner.
pub(crate) const OWNER: Uuid = Uuid::from_u128(10);
/// An account that logs check-ins.
pub(crate) const LOGGER: Uuid = Uuid::from_u128(11);
/// An account with no part in the net.
pub(crate) const STRANGER: Uuid = Uuid::from_u128(12);
/// What the clock says when it is first read. Each later read is one more.
pub(crate) const NOW: u64 = 1_800_000_000_000;

/// One call a use case made, with what it passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Call {
    FindSession(Uuid),
    FindDefinition(Uuid),
    FindRole(Uuid, Uuid),
    FindAccount(Uuid),
    IsDisabled(Uuid),
    EventsSince(Uuid, u64),
    Add(Box<WrittenAdd>),
    Edit(Box<WrittenEdit>),
}

/// The answers one method gives, in order. Running out fails the test: an
/// unscripted call is one the test did not expect.
pub(crate) struct Script<T>(Mutex<VecDeque<Result<T, StorageError>>>);

impl<T> Script<T> {
    fn new() -> Self {
        Self(Mutex::new(VecDeque::new()))
    }

    /// Queues the next answer.
    pub(crate) fn push(&self, answer: Result<T, StorageError>) {
        self.0.lock().expect("script").push_back(answer);
    }

    fn next(&self, call: &Call) -> Result<T, StorageError> {
        self.0
            .lock()
            .expect("script")
            .pop_front()
            .unwrap_or_else(|| panic!("no answer is scripted for {call:?}"))
    }
}

type Watcher = Box<dyn Fn(&Call) + Send>;

/// Every port a use case reads or writes, and the clock.
pub(crate) struct Ports {
    pub(crate) sessions: Script<Option<NetSessionRow>>,
    pub(crate) definitions: Script<Option<NetDefinition>>,
    pub(crate) roles: Script<Option<Role>>,
    pub(crate) accounts: Script<Option<Account>>,
    pub(crate) disabled: Script<bool>,
    pub(crate) logs: Script<Vec<SessionEvent>>,
    pub(crate) adds: Script<AddCheckInOutcome>,
    pub(crate) edits: Script<EditCheckInOutcome>,
    calls: Mutex<Vec<Call>>,
    watcher: Mutex<Option<Watcher>>,
    clock_reads: AtomicU64,
}

impl Ports {
    /// Ports with nothing scripted.
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            sessions: Script::new(),
            definitions: Script::new(),
            roles: Script::new(),
            accounts: Script::new(),
            disabled: Script::new(),
            logs: Script::new(),
            adds: Script::new(),
            edits: Script::new(),
            calls: Mutex::new(Vec::new()),
            watcher: Mutex::new(None),
            clock_reads: AtomicU64::new(0),
        })
    }

    /// The access reads over these ports.
    pub(crate) fn access(self: &Arc<Self>) -> SessionAccess {
        SessionAccess {
            net_sessions: self.clone(),
            net_session_roles: self.clone(),
            net_definitions: self.clone(),
        }
    }

    /// Scripts one authorization against the live session. `OWNER` owns the net,
    /// and any other account holds `granted`.
    pub(crate) fn authorizes_as(&self, granted: Option<Role>) {
        self.authorizes(live_session(), granted);
    }

    /// [`Self::authorizes_as`] against another stored row.
    pub(crate) fn authorizes(&self, row: NetSessionRow, granted: Option<Role>) {
        self.sessions.push(Ok(Some(row)));
        self.definitions.push(Ok(Some(definition())));
        self.roles.push(Ok(granted));
    }

    /// Runs `watcher` during each call, once every other task has had a turn.
    pub(crate) fn watch(&self, watcher: impl Fn(&Call) + Send + 'static) {
        *self.watcher.lock().expect("watcher") = Some(Box::new(watcher));
    }

    /// Every call so far, in order.
    pub(crate) fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("calls").clone()
    }

    /// The writes among them.
    pub(crate) fn writes(&self) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| matches!(call, Call::Add(_) | Call::Edit(_)))
            .collect()
    }

    /// How often the clock was read.
    pub(crate) fn clock_reads(&self) -> u64 {
        self.clock_reads.load(Ordering::Relaxed)
    }

    fn answer<'a, T: Send>(&'a self, call: Call, script: &'a Script<T>) -> StorageFuture<'a, T> {
        Box::pin(async move {
            self.calls.lock().expect("calls").push(call.clone());
            settle().await;
            if let Some(watcher) = self.watcher.lock().expect("watcher").as_ref() {
                watcher(&call);
            }
            script.next(&call)
        })
    }
}

impl Clock for Ports {
    fn now_epoch_millis(&self) -> u64 {
        NOW + self.clock_reads.fetch_add(1, Ordering::Relaxed)
    }
}

/// Lets every other task run until it waits for something.
pub(crate) async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

/// What a subscription has queued, one word each.
pub(crate) fn queued(subscription: &mut SessionSubscription) -> Vec<String> {
    std::iter::from_fn(|| subscription.try_recv().ok())
        .map(|message| match message {
            HubMessage::Event(live) => format!("event {}", live.event.seq),
            HubMessage::Next(delta) => format!("next {}", delta.seq),
            HubMessage::Lock(delta) => format!("lock {}", delta.check_in_id),
        })
        .collect()
}

/// A storage failure a retry may mend.
pub(crate) fn fault() -> StorageError {
    StorageFault::PoolTimeout.into()
}

/// A record no later try can read.
pub(crate) fn unreadable() -> StorageError {
    StorageError::Unreplayable { column: "payload" }
}

/// An add as it reached the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WrittenAdd {
    pub(crate) session_id: Uuid,
    pub(crate) callsign: Callsign,
    pub(crate) check_in_id: Uuid,
    pub(crate) client_event_id: Option<Uuid>,
    pub(crate) signal_report: Option<SignalReport>,
    pub(crate) staying: StayingStatus,
    pub(crate) name: Option<Name>,
    pub(crate) location: Option<Location>,
    pub(crate) grid: Option<Grid>,
    pub(crate) source: CheckInSource,
    pub(crate) via: Option<Via>,
    pub(crate) relayed_by: Option<Callsign>,
    pub(crate) added_by_callsign: Option<Callsign>,
    pub(crate) actor_id: Option<Uuid>,
    pub(crate) at_millis: u64,
}

impl From<NewCheckIn<'_>> for WrittenAdd {
    fn from(new: NewCheckIn<'_>) -> Self {
        let NewCheckIn {
            session_id,
            callsign,
            check_in_id,
            client_event_id,
            signal_report,
            staying,
            name,
            location,
            grid,
            source,
            via,
            relayed_by,
            added_by_callsign,
            actor_id,
            at_millis,
        } = new;
        Self {
            session_id,
            callsign: callsign.clone(),
            check_in_id,
            client_event_id,
            signal_report: signal_report.cloned(),
            staying,
            name: name.cloned(),
            location: location.cloned(),
            grid: grid.cloned(),
            source,
            via: via.cloned(),
            relayed_by: relayed_by.cloned(),
            added_by_callsign: added_by_callsign.cloned(),
            actor_id,
            at_millis,
        }
    }
}

/// An edit as it reached the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WrittenEdit {
    pub(crate) session_id: Uuid,
    pub(crate) check_in_id: Uuid,
    pub(crate) expected_version: u64,
    pub(crate) callsign: Callsign,
    pub(crate) name: Option<Name>,
    pub(crate) location: Option<Location>,
    pub(crate) grid: Option<Grid>,
    pub(crate) signal_report: Option<SignalReport>,
    pub(crate) staying: StayingStatus,
    pub(crate) precedence: Precedence,
    pub(crate) traffic: Option<TrafficCount>,
    pub(crate) notes: Option<Note>,
    pub(crate) public_note: Option<Note>,
    pub(crate) via: Option<Via>,
    pub(crate) relayed_by: Option<Callsign>,
    pub(crate) actor_id: Option<Uuid>,
    pub(crate) at_millis: u64,
}

impl From<CheckInEdit<'_>> for WrittenEdit {
    fn from(edit: CheckInEdit<'_>) -> Self {
        let CheckInEdit {
            session_id,
            check_in_id,
            expected_version,
            callsign,
            name,
            location,
            grid,
            signal_report,
            staying,
            precedence,
            traffic,
            notes,
            public_note,
            via,
            relayed_by,
            actor_id,
            at_millis,
        } = edit;
        Self {
            session_id,
            check_in_id,
            expected_version,
            callsign: callsign.clone(),
            name: name.cloned(),
            location: location.cloned(),
            grid: grid.cloned(),
            signal_report: signal_report.cloned(),
            staying,
            precedence,
            traffic,
            notes: notes.cloned(),
            public_note: public_note.cloned(),
            via: via.cloned(),
            relayed_by: relayed_by.cloned(),
            actor_id,
            at_millis,
        }
    }
}

/// A callsign the test knows to be good.
pub(crate) fn call(text: &str) -> Callsign {
    parse_callsign(text).expect("a callsign")
}

/// The stored row of a live session, controlled by `OWNER`.
pub(crate) fn live_session() -> NetSessionRow {
    let net = definition();
    NetSessionRow {
        id: SESSION,
        definition_id: DEFINITION,
        definition_version: net.definition_version,
        definition_snapshot: DefinitionSnapshot::from_definition(&net),
        lifecycle: SessionLifecycle::Live,
        started_at_millis: Some(NOW - 1_000),
        closed_at_millis: None,
        control_state: ControlState::Active,
        active_ncs_account_id: Some(OWNER),
        stalled_at_millis: None,
        last_seq: 3,
        created_at_millis: NOW - 1_000,
        updated_at_millis: NOW - 1_000,
    }
}

/// The net, owned by `OWNER` alone.
pub(crate) fn definition() -> NetDefinition {
    NetDefinition {
        id: DEFINITION,
        definition_version: 1,
        title: "Scripted Net".to_owned(),
        description: None,
        country: None,
        state: None,
        grid: None,
        connections: connections(),
        net_category: NetCategory::RagChew,
        net_type: NetType::Open,
        expected_duration_minutes: None,
        visibility: Visibility::Listed,
        link_token: "token".to_owned(),
        owner_account_ids: vec![OWNER],
        created_at_millis: 0,
        updated_at_millis: 0,
        archived_at_millis: None,
    }
}

fn connections() -> NetConnectionSet {
    let echolink = RawNetConnection {
        kind: Some("echolink".to_owned()),
        node: Some("123456".to_owned()),
        ..RawNetConnection::default()
    };
    parse_connection_set(vec![(CONNECTION, echolink)], None).expect("a connection set")
}

/// A verified account with a full profile.
pub(crate) fn account(id: Uuid, callsign: &str) -> Account {
    Account {
        id,
        email: "op@example.com".to_owned(),
        email_verified_at_millis: Some(1),
        callsign: Some(callsign.to_owned()),
        display_name: Some("Profile Name".to_owned()),
        location: Some("Profile Town".to_owned()),
        grid: Some("FN31".to_owned()),
        avatar_url: None,
        deleted_at_millis: None,
        disabled_at_millis: None,
    }
}

/// One event of the session's log.
pub(crate) fn event(seq: u64, actor_id: Option<Uuid>, body: SessionEventBody) -> SessionEvent {
    SessionEvent {
        seq,
        actor_id,
        at: NOW - 1_000 + seq,
        body,
    }
}

/// The log's first event.
pub(crate) fn started() -> SessionEvent {
    event(
        1,
        Some(OWNER),
        SessionEventBody::SessionStarted {
            definition_id: DEFINITION,
            definition_version: 1,
            ncs_callsign: None,
        },
    )
}

/// `ENTRY` as an operator logged it, with nothing but a callsign.
pub(crate) fn staff_entry(seq: u64, callsign: &str, added_by: Uuid) -> SessionEvent {
    entry(seq, callsign, added_by, CheckInSource::Staff)
}

/// `ENTRY` as its own station checked in.
pub(crate) fn self_entry(seq: u64, callsign: &str, added_by: Uuid) -> SessionEvent {
    entry(seq, callsign, added_by, CheckInSource::SelfService)
}

fn entry(seq: u64, callsign: &str, added_by: Uuid, source: CheckInSource) -> SessionEvent {
    event(
        seq,
        Some(added_by),
        SessionEventBody::CheckinAdded {
            check_in_id: ENTRY,
            callsign: call(callsign),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::default(),
            name: None,
            location: None,
            grid: None,
            source,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
        },
    )
}

/// The edit that fills every editable field of `ENTRY`, none with its default.
pub(crate) fn filled(seq: u64) -> SessionEvent {
    event(
        seq,
        Some(OWNER),
        SessionEventBody::CheckinUpdated {
            check_in_id: ENTRY,
            callsign: call("W5ABC"),
            name: parse_name("Stored Name").expect("a name"),
            location: parse_location("Stored Town").expect("a location"),
            grid: parse_grid("EM12").ok(),
            signal_report: parse_signal_report("57").expect("a report"),
            staying: StayingStatus::StayingForComments,
            precedence: Precedence::Priority,
            traffic: parse_traffic_count(Some(4)).expect("a count"),
            notes: parse_note("stored staff note").expect("a note"),
            public_note: parse_note("stored public note").expect("a note"),
            via: Some(Via::Connection(CONNECTION)),
            relayed_by: Some(call("W9XYZ")),
        },
    )
}

#[expect(unused_variables, reason = "a method no use case calls has no script")]
impl NetSessionStore for Ports {
    fn start_audited<'a>(
        &'a self,
        definition: &'a NetDefinition,
        actor: Uuid,
        ncs_callsign: Option<&'a Callsign>,
        started_at_millis: u64,
    ) -> StorageFuture<'a, StartOutcome> {
        unreachable!("no use case calls this")
    }

    fn close(
        &self,
        session_id: Uuid,
        closed_at_millis: u64,
        actor_id: Option<Uuid>,
    ) -> StorageFuture<'_, CloseOutcome> {
        unreachable!("no use case calls this")
    }

    fn close_audited(
        &self,
        session_id: Uuid,
        closed_at_millis: u64,
        actor_id: Option<Uuid>,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, CloseOutcome> {
        unreachable!("no use case calls this")
    }

    fn stall(&self, session_id: Uuid, at_millis: u64) -> StorageFuture<'_, StallOutcome> {
        unreachable!("no use case calls this")
    }

    fn resume(&self, session_id: Uuid, at_millis: u64) -> StorageFuture<'_, ResumeOutcome> {
        unreachable!("no use case calls this")
    }

    fn hand_off<'a>(
        &'a self,
        session_id: Uuid,
        caller: Uuid,
        new_ncs_account_id: Uuid,
        new_ncs_callsign: Option<&'a Callsign>,
        at_millis: u64,
    ) -> StorageFuture<'a, HandoffOutcome> {
        unreachable!("no use case calls this")
    }

    fn claim_control<'a>(
        &'a self,
        session_id: Uuid,
        claimer: Uuid,
        claimer_callsign: Option<&'a Callsign>,
        at_millis: u64,
    ) -> StorageFuture<'a, ClaimControlOutcome> {
        unreachable!("no use case calls this")
    }

    fn list_live_control_states(&self) -> StorageFuture<'_, Vec<LiveSessionControl>> {
        unreachable!("no use case calls this")
    }

    fn find_live_session_id_by_definition(
        &self,
        definition_id: Uuid,
    ) -> StorageFuture<'_, Option<Uuid>> {
        unreachable!("no use case calls this")
    }

    fn find(&self, id: Uuid) -> StorageFuture<'_, Option<NetSessionRow>> {
        self.answer(Call::FindSession(id), &self.sessions)
    }
}

#[expect(unused_variables, reason = "a method no use case calls has no script")]
impl NetDefinitionStore for Ports {
    fn create_audited<'a>(
        &'a self,
        fields: &'a NetDefinitionFields,
        connections: &'a NetConnectionSet,
        owner_account_id: Uuid,
        link_token: &'a str,
        now_millis: u64,
    ) -> StorageFuture<'a, NetDefinition> {
        unreachable!("no use case calls this")
    }

    fn find_by_id(&self, id: Uuid) -> StorageFuture<'_, Option<NetDefinition>> {
        self.answer(Call::FindDefinition(id), &self.definitions)
    }

    fn find_by_link_token<'a>(
        &'a self,
        token: &'a str,
    ) -> StorageFuture<'a, Option<NetDefinition>> {
        unreachable!("no use case calls this")
    }

    fn list_owned_page(
        &self,
        account_id: Uuid,
        limit: usize,
        cursor: Option<PageCursor>,
    ) -> StorageFuture<'_, Page<NetDefinition>> {
        unreachable!("no use case calls this")
    }

    fn update_audited<'a>(
        &'a self,
        id: Uuid,
        fields: &'a NetDefinitionFields,
        now_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'a, NetDefinition> {
        unreachable!("no use case calls this")
    }

    fn update_connections_audited<'a>(
        &'a self,
        id: Uuid,
        expected_version: i32,
        connections: &'a NetConnectionSet,
        now_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'a, Option<NetDefinition>> {
        unreachable!("no use case calls this")
    }

    fn count_active_owned_nets(&self, account_id: Uuid) -> StorageFuture<'_, i64> {
        unreachable!("no use case calls this")
    }

    fn owned_active_definitions(&self, account_id: Uuid) -> StorageFuture<'_, Vec<(Uuid, String)>> {
        unreachable!("no use case calls this")
    }

    fn add_owner(
        &self,
        net_definition_id: Uuid,
        account_id: Uuid,
        now_millis: u64,
        max_owners: usize,
    ) -> StorageFuture<'_, AddOwnerOutcome> {
        unreachable!("no use case calls this")
    }

    fn remove_owner(
        &self,
        net_definition_id: Uuid,
        account_id: Uuid,
    ) -> StorageFuture<'_, RemoveOwnerOutcome> {
        unreachable!("no use case calls this")
    }

    fn owners_with_callsign(
        &self,
        net_definition_id: Uuid,
    ) -> StorageFuture<'_, Vec<(Uuid, Option<String>)>> {
        unreachable!("no use case calls this")
    }

    fn archive_ownerless(&self, now_millis: u64) -> StorageFuture<'_, u64> {
        unreachable!("no use case calls this")
    }

    fn archive_audited(
        &self,
        id: Uuid,
        now_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, bool> {
        unreachable!("no use case calls this")
    }
}

#[expect(unused_variables, reason = "a method no use case calls has no script")]
impl SessionRoleStore for Ports {
    fn grant_audited(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        role: Role,
        granted_by: Uuid,
        audited_at_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, ()> {
        unreachable!("no use case calls this")
    }

    fn revoke_if_role_audited(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        expected_role: Role,
        audited_at_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, RevokeOutcome> {
        unreachable!("no use case calls this")
    }

    fn find_role(&self, session_id: Uuid, account_id: Uuid) -> StorageFuture<'_, Option<Role>> {
        self.answer(Call::FindRole(session_id, account_id), &self.roles)
    }

    fn list_grants(&self, session_id: Uuid) -> StorageFuture<'_, Vec<RoleGrant>> {
        unreachable!("no use case calls this")
    }
}

#[expect(unused_variables, reason = "a method no use case calls has no script")]
impl AccountStore for Ports {
    fn find_by_email<'a>(&'a self, email: &'a str) -> StorageFuture<'a, Option<Account>> {
        unreachable!("no use case calls this")
    }

    fn find_by_callsign<'a>(&'a self, callsign: &'a str) -> StorageFuture<'a, Option<Account>> {
        unreachable!("no use case calls this")
    }

    fn find_by_id(&self, id: Uuid) -> StorageFuture<'_, Option<Account>> {
        self.answer(Call::FindAccount(id), &self.accounts)
    }

    fn create_verified_and_attach<'a>(
        &'a self,
        email: &'a str,
        now_millis: u64,
    ) -> StorageFuture<'a, Account> {
        unreachable!("no use case calls this")
    }

    fn verify_and_attach(&self, account_id: Uuid, now_millis: u64) -> StorageFuture<'_, ()> {
        unreachable!("no use case calls this")
    }

    fn set_callsign<'a>(
        &'a self,
        account_id: Uuid,
        callsign: &'a str,
        now_millis: u64,
    ) -> StorageFuture<'a, SetCallsignOutcome> {
        unreachable!("no use case calls this")
    }

    fn update_profile<'a>(
        &'a self,
        account_id: Uuid,
        fields: &'a ProfileFields,
        now_millis: u64,
    ) -> StorageFuture<'a, ()> {
        unreachable!("no use case calls this")
    }

    fn soft_delete_audited(
        &self,
        account_id: Uuid,
        now_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, SoftDeleteOutcome> {
        unreachable!("no use case calls this")
    }

    fn finalize_deletions_erasing(
        &self,
        now_millis: u64,
        grace_millis: u64,
    ) -> StorageFuture<'_, Vec<Uuid>> {
        unreachable!("no use case calls this")
    }

    fn finalize_account(&self, account_id: Uuid) -> StorageFuture<'_, bool> {
        unreachable!("no use case calls this")
    }

    fn disable_audited<'a>(
        &'a self,
        account_id: Uuid,
        now_millis: u64,
        reason: Option<&'a str>,
        admin: Uuid,
    ) -> StorageFuture<'a, DisableOutcome> {
        unreachable!("no use case calls this")
    }

    fn reenable_audited(
        &self,
        account_id: Uuid,
        now_millis: u64,
        admin: Uuid,
    ) -> StorageFuture<'_, ReenableOutcome> {
        unreachable!("no use case calls this")
    }

    fn is_disabled(&self, account_id: Uuid) -> StorageFuture<'_, bool> {
        self.answer(Call::IsDisabled(account_id), &self.disabled)
    }
}

#[expect(unused_variables, reason = "a method no use case calls has no script")]
impl SessionEventStore for Ports {
    fn events_since(&self, session_id: Uuid, since: u64) -> StorageFuture<'_, Vec<SessionEvent>> {
        self.answer(Call::EventsSince(session_id, since), &self.logs)
    }

    fn self_check_ins(&self, account_id: Uuid) -> StorageFuture<'_, Vec<SelfCheckIn>> {
        unreachable!("no use case calls this")
    }

    fn self_check_ins_page(
        &self,
        account_id: Uuid,
        limit: usize,
        cursor: Option<PageCursor>,
    ) -> StorageFuture<'_, Page<SelfCheckInEntry>> {
        unreachable!("no use case calls this")
    }
}

#[expect(unused_variables, reason = "a method no use case calls has no script")]
impl SessionWriteStore for Ports {
    fn add_check_in<'a>(
        &'a self,
        check_in: NewCheckIn<'a>,
    ) -> StorageFuture<'a, AddCheckInOutcome> {
        self.answer(Call::Add(Box::new(check_in.into())), &self.adds)
    }

    fn edit_check_in<'a>(&'a self, edit: CheckInEdit<'a>) -> StorageFuture<'a, EditCheckInOutcome> {
        self.answer(Call::Edit(Box::new(edit.into())), &self.edits)
    }

    fn remove_check_in(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        expected_version: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, EditCheckInOutcome> {
        unreachable!("no use case calls this")
    }

    fn moderate_check_in(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        block: bool,
        expected_version: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, ModerateOutcome> {
        unreachable!("no use case calls this")
    }

    fn enrich_check_in<'a>(
        &'a self,
        enrichment: CheckInEnrichment<'a>,
    ) -> StorageFuture<'a, EnrichOutcome> {
        unreachable!("no use case calls this")
    }

    fn reorder_roster(
        &self,
        session_id: Uuid,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, ReorderOutcome> {
        unreachable!("no use case calls this")
    }

    fn arrange_roster<'a>(
        &'a self,
        session_id: Uuid,
        order: &'a [Uuid],
        expected_order_seq: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'a, ArrangeOutcome> {
        unreachable!("no use case calls this")
    }

    fn set_roster_order_mode(
        &self,
        session_id: Uuid,
        mode: RosterOrderMode,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, OrderModeOutcome> {
        unreachable!("no use case calls this")
    }

    fn set_worked_station(
        &self,
        session_id: Uuid,
        check_in_id: Option<Uuid>,
        expected_roll_seq: Option<u64>,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, WorkedStationOutcome> {
        unreachable!("no use case calls this")
    }

    fn roll_call<'a>(
        &'a self,
        session_id: Uuid,
        command: &'a RollCallCommand,
        expected_roll_seq: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'a, RollCallOutcome> {
        unreachable!("no use case calls this")
    }

    fn set_net_note(
        &self,
        session_id: Uuid,
        note: Option<Note>,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, NoteOutcome> {
        unreachable!("no use case calls this")
    }

    fn change_frequency(
        &self,
        session_id: Uuid,
        connection_id: Uuid,
        operating_frequency_hz: i64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, ChangeFrequencyOutcome> {
        unreachable!("no use case calls this")
    }
}
