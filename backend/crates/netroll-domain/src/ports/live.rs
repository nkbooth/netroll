// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! A running net session: its row, its writes, its event log, its staff and
//! what the net remembers about its stations.

// Every write outcome carries the EXACT appended `SessionEvent` so a caller can
// broadcast it without a second, fallible re-query. Boxing it would put a heap
// allocation on every session write to shrink a value that is moved once and
// immediately matched on.
#![allow(clippy::large_enum_variant)]

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::admin::PageCursor;
use crate::arrange::ArrangeRefusal;
use crate::audit::AuditEntry;
use crate::authz::Role;
use crate::callsign::Callsign;
use crate::check_in::{
    CheckInSource, EnrichmentSource, Location, Name, Note, Precedence, SignalReport, StayingStatus,
    TrafficCount,
};
use crate::event::SessionEvent;
use crate::fold::{ControlState, RosterOrderMode, SessionLifecycle};
use crate::net::NetDefinition;
use crate::net::connection::Via;
use crate::net::wire::{NetConnectionWire, wire_connections};
use crate::ports::storage::{Page, StorageFuture};
use crate::profile::Grid;
use crate::roll_call::{RollCallCommand, RollCallRefusal};

/// A net session's life: its start and close, who controls it, and its stored
/// row.
pub trait NetSessionStore {
    /// Starts a live session with `actor` in control, as one write with its
    /// first event and the audit row
    /// [`session_started`](crate::audit::session_started) builds. An archived
    /// net, or one already live, is an outcome that writes nothing.
    fn start_audited<'a>(
        &'a self,
        definition: &'a NetDefinition,
        actor: Uuid,
        ncs_callsign: Option<&'a Callsign>,
        started_at_millis: u64,
    ) -> StorageFuture<'a, StartOutcome>;

    /// Closes a live session with no audit row. Only the presence monitor may
    /// call it, because its auto-close has no actor to name; a person's close
    /// is [`Self::close_audited`].
    fn close(
        &self,
        session_id: Uuid,
        closed_at_millis: u64,
        actor_id: Option<Uuid>,
    ) -> StorageFuture<'_, CloseOutcome>;

    /// Closes a live session, as one write with its event and `audit`. A
    /// refused close writes neither.
    fn close_audited(
        &self,
        session_id: Uuid,
        closed_at_millis: u64,
        actor_id: Option<Uuid>,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, CloseOutcome>;

    /// Marks a live, active session stalled. A repeat changes nothing.
    fn stall(&self, session_id: Uuid, at_millis: u64) -> StorageFuture<'_, StallOutcome>;

    /// Returns a stalled session to active under the same net control. A repeat
    /// changes nothing.
    fn resume(&self, session_id: Uuid, at_millis: u64) -> StorageFuture<'_, ResumeOutcome>;

    /// Moves control of an active session from `caller` to another account.
    /// Refused unless `caller` holds it.
    fn hand_off<'a>(
        &'a self,
        session_id: Uuid,
        caller: Uuid,
        new_ncs_account_id: Uuid,
        new_ncs_callsign: Option<&'a Callsign>,
        at_millis: u64,
    ) -> StorageFuture<'a, HandoffOutcome>;

    /// Gives control of a stalled session to `claimer` and returns it to
    /// active. Refused unless it is stalled.
    fn claim_control<'a>(
        &'a self,
        session_id: Uuid,
        claimer: Uuid,
        claimer_callsign: Option<&'a Callsign>,
        at_millis: u64,
    ) -> StorageFuture<'a, ClaimControlOutcome>;

    /// Every live session's control state, for the presence monitor.
    fn list_live_control_states(&self) -> StorageFuture<'_, Vec<LiveSessionControl>>;

    /// The net's live session, or `None`. A net has at most one.
    fn find_live_session_id_by_definition(
        &self,
        definition_id: Uuid,
    ) -> StorageFuture<'_, Option<Uuid>>;

    /// Looks up a session by id.
    fn find(&self, id: Uuid) -> StorageFuture<'_, Option<NetSessionRow>>;
}

/// Writes to a live session's roster, cursor, notes and frequency. Each is one
/// atomic write that returns the events it recorded; a session that is not live
/// is an outcome that records nothing.
pub trait SessionWriteStore {
    /// Adds a station to the roster. An account blocked from the session, one
    /// that already checked itself in, and a repeat of one `client_event_id`
    /// are outcomes that add nothing.
    fn add_check_in<'a>(&'a self, check_in: NewCheckIn<'a>)
    -> StorageFuture<'a, AddCheckInOutcome>;

    /// Replaces a roster entry's fields if `expected_version` is still current.
    fn edit_check_in<'a>(&'a self, edit: CheckInEdit<'a>) -> StorageFuture<'a, EditCheckInOutcome>;

    /// Removes a roster entry if `expected_version` is still current. The log
    /// keeps the removal.
    fn remove_check_in(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        expected_version: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, EditCheckInOutcome>;

    /// Removes a disruptive station if `expected_version` is still current and,
    /// with `block`, blocks its account from the session. Blocking an entry
    /// that has no account records nothing, not even the removal.
    fn moderate_check_in(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        block: bool,
        expected_version: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, ModerateOutcome>;

    /// Fills the fields a lookup found, for an entry that still has the
    /// callsign that was looked up. It never overwrites what is there.
    fn enrich_check_in<'a>(
        &'a self,
        enrichment: CheckInEnrichment<'a>,
    ) -> StorageFuture<'a, EnrichOutcome>;

    /// Puts the roster in precedence order, which clears an arrangement.
    fn reorder_roster(
        &self,
        session_id: Uuid,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, ReorderOutcome>;

    /// Records net control's own order if `expected_order_seq` is still
    /// current.
    fn arrange_roster<'a>(
        &'a self,
        session_id: Uuid,
        order: &'a [Uuid],
        expected_order_seq: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'a, ArrangeOutcome>;

    /// Sets how the roster is ordered from now on.
    fn set_roster_order_mode(
        &self,
        session_id: Uuid,
        mode: RosterOrderMode,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, OrderModeOutcome>;

    /// Moves the cursor to `check_in_id`, or clears it. With
    /// `expected_roll_seq`, only if that is still current.
    fn set_worked_station(
        &self,
        session_id: Uuid,
        check_in_id: Option<Uuid>,
        expected_roll_seq: Option<u64>,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, WorkedStationOutcome>;

    /// Applies one roll-call command if `expected_roll_seq` is still current.
    /// All of the events it plans are recorded, or none.
    fn roll_call<'a>(
        &'a self,
        session_id: Uuid,
        command: &'a RollCallCommand,
        expected_roll_seq: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'a, RollCallOutcome>;

    /// Sets the net's note, or clears it.
    fn set_net_note(
        &self,
        session_id: Uuid,
        note: Option<Note>,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, NoteOutcome>;

    /// Moves one connection of the session to another frequency.
    /// `connection_id` is one the session was started with.
    fn change_frequency(
        &self,
        session_id: Uuid,
        connection_id: Uuid,
        operating_frequency_hz: i64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, ChangeFrequencyOutcome>;
}

/// The staff roles granted on each session.
pub trait SessionRoleStore {
    /// Grants `role`, replacing any the account held on the session, as one
    /// write with `audit`.
    fn grant_audited(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        role: Role,
        granted_by: Uuid,
        audited_at_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, ()>;

    /// Revokes the account's role if it is still `expected_role`, as one write
    /// with `audit`. A role that changed since it was read is not revoked, and
    /// no row is written.
    fn revoke_if_role_audited(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        expected_role: Role,
        audited_at_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, RevokeOutcome>;

    /// The role the account was granted on the session, if any.
    fn find_role(&self, session_id: Uuid, account_id: Uuid) -> StorageFuture<'_, Option<Role>>;

    /// Every role granted on the session with the holder's callsign, in a
    /// stable order. Owners are not listed.
    fn list_grants(&self, session_id: Uuid) -> StorageFuture<'_, Vec<RoleGrant>>;
}

/// The append-only log a session is folded from.
pub trait SessionEventStore {
    /// The session's events after `since`, in order; `0` reads the whole log. A
    /// log this version can no longer read is
    /// [`StorageError::Unreplayable`](super::storage::StorageError::Unreplayable).
    fn events_since(&self, session_id: Uuid, since: u64) -> StorageFuture<'_, Vec<SessionEvent>>;

    /// Every check-in the account made for itself, oldest first, for the
    /// personal-data export. A station it logged for someone else is not its
    /// own.
    fn self_check_ins(&self, account_id: Uuid) -> StorageFuture<'_, Vec<SelfCheckIn>>;

    /// One page of the account's own check-ins, newest first. It leaves out
    /// those of a session whose connections can no longer be read, which
    /// [`Self::self_check_ins`] keeps.
    fn self_check_ins_page(
        &self,
        account_id: Uuid,
        limit: usize,
        cursor: Option<PageCursor>,
    ) -> StorageFuture<'_, Page<SelfCheckInEntry>>;
}

/// What each net remembers about the stations that check in.
pub trait RosterMemoryStore {
    /// The name and location this net last saw for `callsign`. Another net's
    /// memory is never read.
    fn lookup<'a>(
        &'a self,
        definition_id: Uuid,
        callsign: &'a str,
    ) -> StorageFuture<'a, Option<RememberedStation>>;
}

/// The definition fields a live-session view renders, frozen BY VALUE at
/// session start. Stored as JSONB, so a new definition field never forces a
/// `net_sessions` migration. Enum-ish fields are their stable string tokens.
///
/// **`connections` is REQUIRED and carries no `#[serde(default)]`.** A default
/// cannot tell "a row written before connections existed" from "the writer
/// regressed and dropped the key", and it would render such a net with no way
/// to reach it. A snapshot without the key fails to decode, and that failure
/// reaches the operator as `/errors/unreplayable-log`, not as a blank roster.
///
/// Historical snapshots still carry `band`, `mode` and `plannedFrequencyHz`
/// flat, since MOVED into `connections[0]` (the data survives, just relocated),
/// and six genuinely retired flat keys whose data is gone (`repeaterOffsetHz`,
/// `toneMode`, `toneValue`, `echolinkNode`, `reflector`, `allstarNode`); serde
/// ignores an unknown key either way. This struct must NEVER gain
/// `deny_unknown_fields`, which would turn every one of them into a dead
/// session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionSnapshot {
    /// Net title.
    pub title: String,
    /// Free-text description, or `None` (omitted from JSON when absent).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub description: Option<String>,
    /// Every way to reach this net, in the owner's order. Required, with NO
    /// `#[serde(default)]` — see the type's own doc. The ids are the
    /// DEFINITION's, not freshly minted: a check-in's `via` keys on exactly this
    /// value, and a re-minted id would leave every `via` dangling.
    pub connections: Vec<NetConnectionWire>,
    /// Net category token.
    pub net_category: String,
    /// Net type token.
    pub net_type: String,
    /// Country, or `None`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub country: Option<String>,
    /// State/province, or `None`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub state: Option<String>,
    /// Canonical Maidenhead grid, or `None`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub grid: Option<String>,
}

impl DefinitionSnapshot {
    /// Freezes the fields a live session renders, as the definition has them now.
    // EXHAUSTIVE destructure, no `..` rest pattern: this function once read the
    // fields one by one, and when `NetDefinition` gained `connections` it still
    // compiled and silently froze a snapshot with no way to reach the net. A new
    // field must be named here, and a human must decide whether the snapshot
    // carries it. `roster_projection_sites.rs` reds when the `_` arms move.
    pub fn from_definition(definition: &NetDefinition) -> Self {
        let NetDefinition {
            title,
            description,
            connections,
            net_category,
            net_type,
            country,
            state,
            grid,
            // Provenance the row carries in its OWN columns.
            id: _,
            definition_version: _,
            // Not render-relevant once started, and re-reading them would
            // reintroduce exactly the cascade the snapshot exists to prevent.
            expected_duration_minutes: _,
            visibility: _,
            link_token: _,
            owner_account_ids: _,
            created_at_millis: _,
            updated_at_millis: _,
            archived_at_millis: _,
        } = definition;
        Self {
            title: title.clone(),
            description: description.clone(),
            connections: wire_connections(connections),
            net_category: net_category.as_str().to_owned(),
            net_type: net_type.as_str().to_owned(),
            country: country.clone(),
            state: state.clone(),
            grid: grid.clone(),
        }
    }
}

/// A `net_sessions` row: provenance, the decoded frozen snapshot, and the
/// projected lifecycle/timing/counter columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetSessionRow {
    /// UUIDv7 primary key.
    pub id: Uuid,
    /// The definition this session was spawned from (provenance; the FK is
    /// non-cascading so the session outlives definition deletion).
    pub definition_id: Uuid,
    /// The definition version frozen at start.
    pub definition_version: i32,
    /// The definition's render-relevant fields, frozen at start.
    pub definition_snapshot: DefinitionSnapshot,
    /// The projected lifecycle.
    pub lifecycle: SessionLifecycle,
    /// When the session started, epoch millis, or `None`.
    pub started_at_millis: Option<u64>,
    /// When the session closed, epoch millis, or `None`.
    pub closed_at_millis: Option<u64>,
    /// Orthogonal to `lifecycle`; denormalized so the presence sweep reads it
    /// without folding the log.
    pub control_state: ControlState,
    /// The single server-authoritative active NCS, or `None` when no starter
    /// is recoverable.
    pub active_ncs_account_id: Option<Uuid>,
    /// When the session stalled, or `None` while active — the auto-close clock.
    pub stalled_at_millis: Option<u64>,
    /// The highest `seq` assigned so far (the per-session counter).
    pub last_seq: i64,
    /// Creation instant, epoch millis.
    pub created_at_millis: u64,
    /// Last-update instant, epoch millis.
    pub updated_at_millis: u64,
}

/// The outcome of [`NetSessionStore::start_audited`]: success carries the row; refusal
/// names WHY, so the HTTP layer maps each reason to its own problem+json.
#[derive(Debug)]
pub enum StartOutcome {
    /// The session was created and its first `session.started` event appended,
    /// atomically. Boxed so the unit arms do not carry the row's size.
    Started(Box<NetSessionRow>),
    /// The definition was archived (or vanished) at INSERT time — including a
    /// race where it was archived AFTER the caller's own pre-flight check.
    DefinitionArchived,
    /// A live session already exists for this definition; the partial unique
    /// index refused a second one.
    AlreadyLive,
}

/// The outcome of [`NetSessionStore::close`]: refusal names WHY, so two racing
/// closes cannot both append `session.closed`.
#[derive(Debug)]
pub enum CloseOutcome {
    /// The `session.closed` event was appended and the projection flipped,
    /// atomically. Carries the exact appended event so the post-commit publish
    /// never depends on a later, fallible re-query.
    Closed(SessionEvent),
    /// The row exists but was no longer `live` at write time (already closed
    /// by this same request's stale pre-flight read, or by a concurrent
    /// winner). No event was appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`SessionWriteStore::change_frequency`]. The guarded UPDATE is
/// the authority, not the caller's unlocked pre-check: a session closing
/// between the two still refuses the change here with no phantom event.
#[derive(Debug)]
pub enum ChangeFrequencyOutcome {
    /// The `frequency.changed` event was appended behind the live/active guard.
    Changed(SessionEvent),
    /// The named connection is not one this session froze at start. Appending
    /// anyway would write a frequency no surface could render, because every
    /// one of them reads the snapshot's set.
    ConnectionUnknown,
    /// The named connection IS on this session, and is not a thing a frequency
    /// belongs to — an EchoLink node, a DMR talkgroup, a reflector. The same
    /// reasoning as [`Self::ConnectionUnknown`], one kind-check further: every
    /// renderer hides a frequency on such a connection, so appending the event
    /// would write a permanent record no surface could ever show.
    ConnectionCarriesNoFrequency,
    /// The row exists but was no longer `live` at write time (already closed by
    /// this same request's stale pre-flight read, or by a concurrent winner).
    /// No event was appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`SessionWriteStore::add_check_in`]. The roster has NO
/// projection column — it lives entirely in the event log — so the atomic
/// authority is a guarded `updated_at`-only UPDATE that takes the row lock and
/// enforces liveness; the append happens only if it matched, in the SAME
/// transaction.
#[derive(Debug)]
pub enum AddCheckInOutcome {
    /// The `checkin.added` event was appended behind the live-gate.
    Added(SessionEvent),
    /// This check-in is already recorded, so nothing was appended: the caller
    /// returns an idempotent success and does NOT re-publish. Either a
    /// `checkin.added` with the SAME `(session, clientEventId)` exists and the
    /// partial unique index refused the second (a `NULL` id is exempt), or this
    /// is a SELF check-in by an account whose own self check-in is on the roster.
    Duplicate,
    /// The row exists but was no longer `live` at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
    /// A SELF check-in whose account is on this session's blocklist at write
    /// time, re-checked INSIDE this transaction: a block that commits between
    /// the handler's out-of-transaction pre-check and this append is still
    /// caught here. A staff-logged add is never blocked.
    AccountBlocked,
}

/// The outcome of [`SessionWriteStore::edit_check_in`] /
/// [`SessionWriteStore::remove_check_in`]. The version compare-and-swap runs INSIDE
/// the append transaction on the row-locked connection, so no interleaving edit
/// can slip a lost update past it.
#[derive(Debug)]
pub enum EditCheckInOutcome {
    /// The `checkin.updated`/`checkin.removed` event was appended behind the
    /// live-gate AND the version CAS.
    Applied(SessionEvent),
    /// The entry's current version did not match `expectedVersion` (a
    /// lost-update race, or the entry was already removed). No event appended.
    StaleVersion,
    /// The row exists but was no longer `live` at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`SessionWriteStore::moderate_check_in`]. Removal and the
/// optional block run in ONE transaction behind the same live-gate and version
/// CAS as [`EditCheckInOutcome`], so they are all-or-nothing.
#[derive(Debug)]
pub enum ModerateOutcome {
    /// The `checkin.removed` was appended, and the `station.blocked` too when a
    /// block was requested AND the target carried an account.
    Applied(Box<ModerateApplied>),
    /// The entry's current version did not match `expectedVersion`. No event
    /// appended.
    StaleVersion,
    /// A block was requested against an account-less staff-logged entry: there
    /// is no account to key the block on. NOTHING appended, so the removal does
    /// not partially succeed.
    NothingToBlock,
    /// The row exists but was no longer `live` at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The appended events a successful [`ModerateOutcome::Applied`] carries.
#[derive(Debug)]
pub struct ModerateApplied {
    /// The `checkin.removed` event dropping the target row.
    pub removed: SessionEvent,
    /// The `station.blocked` event, present only when a block was requested
    /// against an account-bearing (self-checked-in) entry; `None` for a
    /// remove-only moderation.
    pub blocked: Option<SessionEvent>,
}

/// The outcome of [`SessionWriteStore::reorder_roster`]. The fold, sort and append
/// run on the row-locked connection, so no interleaving edit can slip a stale
/// order past it.
#[derive(Debug)]
pub enum ReorderOutcome {
    /// The precedence order was appended behind the live-gate, as a
    /// `roster.arranged` with `arranged: false`.
    Reordered(SessionEvent),
    /// The roster is unarranged and already in precedence order: no event
    /// appended, to avoid log churn. The caller returns the current summary,
    /// never an error.
    NoOp,
    /// The row exists but was no longer `live` at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`SessionWriteStore::arrange_roster`]: plan and append on the
/// row-locked connection, so the stale check reads the state the append extends.
#[derive(Debug)]
pub enum ArrangeOutcome {
    /// The `roster.arranged` event was appended behind the live-gate.
    Arranged(SessionEvent),
    /// The order already is the base order of an arranged roster: no event, no
    /// broadcast. The caller returns the current summary, never an error.
    NoOp,
    /// The planner refused against the replayed state. No event appended.
    Refused(ArrangeRefusal),
    /// The row exists but was no longer `live` at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`SessionWriteStore::set_worked_station`]. Mirrors
/// [`ReorderOutcome`]: fold, validate and append on the row-locked connection.
#[derive(Debug)]
pub enum WorkedStationOutcome {
    /// The `station.worked-set` event was appended behind the live-gate.
    Set(SessionEvent),
    /// The cursor already pointed where requested: no event, no broadcast. The
    /// caller returns the current summary, never an error.
    NoOp,
    /// `Some(id)` named a `check_in_id` not on the roster; refused before any
    /// append so a phantom cursor can never be recorded.
    UnknownCheckIn,
    /// The caller sent an expected roll seq and it is not the session's.
    /// Checked before the roster and no-op checks. No event appended.
    StaleCursor,
    /// The row exists but was no longer `live` at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`SessionWriteStore::roll_call`]: plan and append on the
/// row-locked connection, so the stale check reads the state the append extends.
#[derive(Debug)]
pub enum RollCallOutcome {
    /// Every planned event was appended, in order, in one transaction.
    Applied(Vec<SessionEvent>),
    /// The planner refused against the replayed state. No event appended.
    Refused(RollCallRefusal),
    /// The row exists but was not live and active at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`SessionWriteStore::set_roster_order_mode`]. Mirrors
/// [`ReorderOutcome`].
#[derive(Debug)]
pub enum OrderModeOutcome {
    /// The `roster.order-mode-set` was appended behind the live-gate.
    Set(SessionEvent),
    /// The session already stood in the requested mode: no event, no
    /// broadcast. The caller returns the current summary, never an error.
    NoOp,
    /// The row exists but was no longer `live` at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`SessionWriteStore::set_net_note`]. Mirrors [`ReorderOutcome`].
#[derive(Debug)]
pub enum NoteOutcome {
    /// The `session.note-set` event was appended behind the live-gate.
    Set(SessionEvent),
    /// The net note already equals the requested value: no event, no
    /// broadcast. The caller returns the current summary, never an error.
    NoOp,
    /// The row exists but was no longer `live` at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`SessionWriteStore::enrich_check_in`]. A late callbook answer
/// is appended only when it fills something; every other case appends nothing
/// and the caller reports which, so a test can tell "ran and chose not to" from
/// "never ran".
#[derive(Debug)]
pub enum EnrichOutcome {
    /// The `checkin.enriched` event was appended behind the live-gate, carrying
    /// only the values that filled a still-empty field.
    Enriched(SessionEvent),
    /// The entry is gone, its callsign was corrected since the lookup, or every
    /// offered value met a field already filled: nothing appended, no version
    /// bump, no 409 caused.
    NoOp,
    /// The row exists but was no longer `live` at write time. No event appended.
    NotLive,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`NetSessionStore::stall`]. The `AND control_state = 'active'`
/// guard is the idempotency authority: a second stall tick over an
/// already-stalled session matches zero rows.
#[derive(Debug)]
pub enum StallOutcome {
    /// The session went `active → stalled`; carries the appended `ncs.stalled`.
    Stalled(SessionEvent),
    /// The row exists but was not `live` + `active` at write time (already
    /// stalled, resumed, claimed, or closed). No event appended — idempotent.
    NotApplicable,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`NetSessionStore::resume`]. Mirrors [`StallOutcome`]; the
/// `AND control_state = 'stalled'` guard is the idempotency authority.
#[derive(Debug)]
pub enum ResumeOutcome {
    /// The session went `stalled → active` (same NCS); carries `ncs.resumed`.
    Resumed(SessionEvent),
    /// The row exists but was not `live` + `stalled` at write time (already
    /// active/claimed/closed). No event appended — idempotent.
    NotApplicable,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`NetSessionStore::hand_off`], the VOLUNTARY handoff on a
/// healthy session. The `AND control_state = 'active' AND
/// active_ncs_account_id = caller` guard is the race authority behind the
/// handler's fast-path checks.
#[derive(Debug)]
pub enum HandoffOutcome {
    /// Control moved to the target; carries the appended `control.handed-off`.
    /// `control_state` stays `active` (stream uninterrupted).
    HandedOff(SessionEvent),
    /// The row exists but was not `live` + `active` with the caller as the
    /// current active NCS at write time (a lost race, or a stall slipped in). No
    /// event appended — the handler maps this to a 409 conflict.
    NotApplicable,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The outcome of [`NetSessionStore::claim_control`], the INVOLUNTARY claim of a
/// STALLED session. The `AND control_state = 'stalled'` guard is the race
/// authority.
#[derive(Debug)]
pub enum ClaimControlOutcome {
    /// The claimer took control; carries the appended `control.handed-off`.
    /// `control_state` returns to `active` under the claimer.
    Claimed(SessionEvent),
    /// The row exists but was not `live` + `stalled` at write time (never
    /// stalled, already resumed, or claimed by a racing winner). No event
    /// appended — the handler maps this to a 409 `control-not-stalled`.
    NotStalled,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// A live session's denormalized control snapshot: the columns the presence
/// sweep needs each tick WITHOUT folding the event log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSessionControl {
    /// The session id.
    pub session_id: Uuid,
    /// The projected control status (`Active`/`Stalled`).
    pub control_state: ControlState,
    /// The single active NCS, or `None` (no active NCS → the safe/inert reading).
    pub active_ncs_account_id: Option<Uuid>,
    /// When the session stalled, epoch millis, or `None` while active — the
    /// auto-close clock.
    pub stalled_at_millis: Option<u64>,
}

/// One explicit role grant paired with its target's callsign for display.
/// The roles-list read joins `net_session_roles` to `accounts`
/// so the console can show WHO holds a role by their ham-facing callsign, not a
/// bare account id. `callsign` is `None` for an account that has not reserved
/// one (callsign is nullable); `granted_by` is `None` when the grantor's
/// account was later deleted (the FK is `ON DELETE SET NULL`). Owner is
/// NOT represented here — it is derived from the definition owner set, never a
/// stored grant, so this is the set of EXPLICIT grants only.
#[derive(Debug, PartialEq, Eq)]
pub struct RoleGrant {
    /// The account the role is granted to.
    pub account_id: Uuid,
    /// The target account's reserved callsign, or `None` if it holds none.
    pub callsign: Option<String>,
    /// The granted role (never `Owner`).
    pub role: Role,
    /// The account that made the grant, or `None` if that account was deleted.
    pub granted_by: Option<Uuid>,
    /// When the grant was created, as epoch millis (the adapter seam converts
    /// the stored `timestamptz` to millis; the HTTP layer renders RFC 3339).
    pub granted_at_millis: u64,
}

/// The outcome of [`SessionRoleStore::revoke_if_role_audited`] — success names whether a
/// grant was actually removed, so the API can answer a revoke of a
/// non-existent grant with a 404 rather than a silent success (mirroring
/// `RemoveOwnerOutcome`).
#[derive(Debug, PartialEq, Eq)]
pub enum RevokeOutcome {
    /// A grant existed for `(session, account)` and was deleted.
    Revoked,
    /// No grant existed for `(session, account)`.
    NotAMember,
}

/// One SELF check-in in an account's personal-data export: a session the
/// account checked ITSELF into (`source = self`), with the
/// session's snapshotted net title and the check-in's own fields. Staff-entered
/// check-ins the account logged for OTHER stations are deliberately excluded —
/// see [`SessionEventStore::self_check_ins`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfCheckIn {
    /// The session the account checked into.
    pub session_id: Uuid,
    /// The net's title, snapshotted onto the session at start.
    pub net_title: String,
    /// The account's own logged callsign.
    pub callsign: Callsign,
    /// The mode-shaped signal report, or `None`.
    pub signal_report: Option<SignalReport>,
    /// The staying status at check-in.
    pub staying: StayingStatus,
    /// The prefilled operator name, or `None`.
    pub name: Option<Name>,
    /// The prefilled free-text location, or `None`.
    pub location: Option<Location>,
    /// WHICH way in the account came in on, as its LABEL, or `None`
    /// when nobody recorded one.
    ///
    /// The LABEL and not the id: this is the account's own copy of its own data,
    /// read by a person, and a snapshot-local UUID is not a fact anybody outside
    /// this database can use. An unresolvable one still says so in words rather
    /// than going blank — going blank would make it indistinguishable from "not
    /// recorded", which is a different fact.
    ///
    /// Resolved against the way in AS IT STOOD when this check-in was logged
    /// — an RF label's frequency is the one in force at
    /// this row's own `seq`, not the planned one and not the one the net later
    /// moved to.
    pub via: Option<String>,
    /// When the check-in was logged, epoch millis.
    pub checked_in_at_millis: u64,
}

/// One entry in the account's OWN check-in history, shaped for the profile
/// widget rather than for a bulk export.
///
/// Deliberately not [`SelfCheckIn`]. The two answer the same ownership question
/// but publish different contracts, and widening the export's row type to serve
/// a widget would widen the export itself — which AC pins.
///
/// Every field here is stable AT ADD TIME. That is the selection rule, not an
/// accident: this read serves `checkin.added` rows and folds neither
/// `checkin.updated` nor `checkin.removed`, so any operator-editable field
/// (signal report, staying, name, location) would be rendered stale with no way
/// for the reader to tell. `callsign` is exempt because the self path forces it
/// from the account profile and ignores any client value; `net_title`/`band`/
/// `mode` are exempt because they come from the session's frozen
/// `definition_snapshot`, which by construction never changes after start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfCheckInEntry {
    /// The event row's id. Carried even though the widget never renders it,
    /// because it is the keyset tiebreak WITHIN a shared `created_at` — without
    /// it a page boundary landing inside a tie skips or repeats a row.
    pub id: Uuid,
    /// The session the account checked into.
    pub session_id: Uuid,
    /// The net's title, snapshotted onto the session at start.
    pub net_title: String,
    /// The band of the connection THIS check-in came in on, or `None`.
    ///
    /// It was once the net's FIRST connection's
    /// band, which is a fact about the net and not about the check-in: on a
    /// cross-mode net it told every EchoLink participant they had been on 20m.
    /// It is now derived from the entry's own `via`, and a check-in whose `via`
    /// is unrecorded, unresolvable or free text reports NO band rather than
    /// position zero's — the substitution is the defect, and an absent band is
    /// already a shape this widget renders (an internet-only net has none).
    pub band: Option<String>,
    /// The mode of the connection this check-in came in on — see [`Self::band`].
    pub mode: Option<String>,
    /// WHICH way in this check-in came in on, as its LABEL, or
    /// `None` when nobody recorded one. The reader's actual answer when `band`
    /// and `mode` are absent because the way in carries neither.
    ///
    /// The label is of the way in AS IT STOOD when this check-in was logged
    /// — an RF frequency in it is the one in force at
    /// this row's own `seq`. Still stable at add time, which is this read's
    /// selection rule: the log before a row does not change after it.
    pub via: Option<String>,
    /// The callsign the account was logged under — meaningful in its own right
    /// for an account that has since changed callsigns.
    pub callsign: Callsign,
    /// When the check-in was logged, epoch millis.
    pub checked_in_at_millis: u64,
}

/// The remembered station identity for a `(definition_id, callsign)` — name and
/// location ONLY. Both `Option` because a callsign may have been
/// logged with only one, or neither, of the two. No operational field is ever
/// carried here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RememberedStation {
    /// The remembered operator name, or `None` if never supplied.
    pub name: Option<String>,
    /// The remembered free-text location, or `None` if never supplied.
    pub location: Option<String>,
}

/// A check-in to add to a live session.
#[derive(Debug, Clone, Copy)]
pub struct NewCheckIn<'a> {
    /// The session it joins.
    pub session_id: Uuid,
    /// The station's callsign.
    pub callsign: &'a Callsign,
    /// The stable id the roster keys on.
    pub check_in_id: Uuid,
    /// The client's idempotency key, when it sent one.
    pub client_event_id: Option<Uuid>,
    /// The signal report, when one was given.
    pub signal_report: Option<&'a SignalReport>,
    /// Whether the station stays or leaves.
    pub staying: StayingStatus,
    /// The operator's name.
    pub name: Option<&'a Name>,
    /// The station's location.
    pub location: Option<&'a Location>,
    /// The station's Maidenhead grid.
    pub grid: Option<&'a Grid>,
    /// Who made the check-in: the station itself or staff.
    pub source: CheckInSource,
    /// The way in the station came in on.
    pub via: Option<&'a Via>,
    /// The station that passed this check-in's traffic.
    pub relayed_by: Option<&'a Callsign>,
    /// The callsign of the operator who logged it.
    pub added_by_callsign: Option<&'a Callsign>,
    /// The acting account.
    pub actor_id: Option<Uuid>,
    /// When it happened, epoch millis.
    pub at_millis: u64,
}

/// The full post-edit state of one roster entry.
#[derive(Debug, Clone, Copy)]
pub struct CheckInEdit<'a> {
    /// The session the entry is on.
    pub session_id: Uuid,
    /// The entry being edited.
    pub check_in_id: Uuid,
    /// The entry version the caller read.
    pub expected_version: u64,
    /// The callsign after the edit.
    pub callsign: &'a Callsign,
    /// The operator's name after the edit.
    pub name: Option<&'a Name>,
    /// The location after the edit.
    pub location: Option<&'a Location>,
    /// The grid after the edit.
    pub grid: Option<&'a Grid>,
    /// The signal report after the edit.
    pub signal_report: Option<&'a SignalReport>,
    /// The staying status after the edit.
    pub staying: StayingStatus,
    /// The precedence after the edit.
    pub precedence: Precedence,
    /// The traffic count after the edit.
    pub traffic: Option<TrafficCount>,
    /// The staff-only note after the edit.
    pub notes: Option<&'a Note>,
    /// The public note after the edit.
    pub public_note: Option<&'a Note>,
    /// The way in after the edit.
    pub via: Option<&'a Via>,
    /// The relaying station after the edit.
    pub relayed_by: Option<&'a Callsign>,
    /// The acting account.
    pub actor_id: Option<Uuid>,
    /// When it happened, epoch millis.
    pub at_millis: u64,
}

/// A callbook answer that arrived after its check-in was saved.
#[derive(Debug, Clone, Copy)]
pub struct CheckInEnrichment<'a> {
    /// The session the entry is on.
    pub session_id: Uuid,
    /// The entry to fill.
    pub check_in_id: Uuid,
    /// The callsign the answer was asked for.
    pub looked_up: &'a Callsign,
    /// The name the merge supplied.
    pub name: Option<&'a Name>,
    /// The location the merge supplied.
    pub location: Option<&'a Location>,
    /// The grid the merge supplied.
    pub grid: Option<&'a Grid>,
    /// Which source answered.
    pub source: EnrichmentSource,
    /// When it happened, epoch millis.
    pub at_millis: u64,
}
