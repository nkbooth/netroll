// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Edits a check-in on a live session. Staff may change every editable field, a
//! Relay three fields of a check-in it logged, and a participant whether they stay.

use std::sync::Arc;

use netroll_domain::authz::{Capability, Role, logged_check_in, owns_check_in, role_has};
use netroll_domain::callsign::{Callsign, parse_callsign};
use netroll_domain::check_in::{
    Location, Name, Note, Precedence, SignalReport, StayingStatus, TrafficCount,
    parse_traffic_count,
};
use netroll_domain::fold::{RosterEntry, replay};
use netroll_domain::net::connection::Via;
use netroll_domain::net::wire::ViaWire;
use netroll_domain::ports::Clock;
use netroll_domain::ports::live::{
    CheckInEdit, EditCheckInOutcome, NetSessionRow, SessionEventStore, SessionWriteStore,
};
use netroll_domain::ports::storage::StorageError;
use netroll_domain::profile::Grid;
use netroll_domain::session_sm::{self, SessionTransitionError};
use serde::Deserialize;
use uuid::Uuid;

use super::check_in_fields::{
    CheckInFieldError, parse_edit_grid, parse_edit_location, parse_edit_name, parse_edit_note,
    parse_edit_relayed_by, parse_edit_signal_report, parse_staying, parse_via, resolve_replace,
};
use super::session_access::{AccessError, SessionAccess};
use crate::post_commit::{PostCommit, PostCommitPanicked};
use crate::undefinable::Undefinable;
use crate::ws::locks::SessionLocks;

/// Declares the check-in edit request's editable field set ONCE and derives the
/// three things that must never drift apart: the request struct, the wire-name
/// list [`EDITABLE_CHECK_IN_FIELDS`], and the partial-body predicate that
/// decides whether the stored entry gets folded.
///
/// These used to be three hand-maintained lists, and a field added to the struct
/// but missed from the predicate silently reopened the field-wipe defect with no
/// compile error and no failing test. The wire name is written beside each field
/// because `macro_rules!` cannot case-convert an identifier.
macro_rules! editable_check_in_request {
    (
        $(#[$struct_meta:meta])*
        struct $name:ident {
            $(
                $(#[$field_meta:meta])*
                $wire:literal => $field:ident : $ty:ty
            ),+ $(,)?
        }
    ) => {
        $(#[$struct_meta])*
        #[derive(Deserialize)]
        #[cfg_attr(test, derive(Default))]
        #[serde(rename_all = "camelCase")]
        pub(crate) struct $name {
            pub(crate) callsign: String,
            $(
                $(#[$field_meta])*
                #[serde(default)]
                pub(crate) $field: Undefinable<$ty>,
            )+
            pub(crate) expected_version: u64,
        }

        /// Every editable check-in field's WIRE name, generated from the single
        /// declaration in [`editable_check_in_request!`].
        ///
        /// `api_check_in_editing.rs` asserts its survival-test seed covers
        /// EXACTLY these names, so a field added to the declaration without
        /// test coverage fails the suite rather than passing silently.
        pub const EDITABLE_CHECK_IN_FIELDS: &[&str] = &[$($wire),+];

        impl $name {
            /// Whether ANY editable field was OMITTED from the request body.
            ///
            /// Generated from the same declaration as the struct, so it can
            /// never fall behind it. A partial body needs the stored entry to
            /// resolve its absent fields against; a body carrying every field
            /// does not, which is what keeps the staff hot path off the fold.
            fn is_partial(&self) -> bool {
                $(self.$field.is_missing())||+
            }
        }
    };
}

editable_check_in_request! {
    /// Edit-a-check-in body: the post-edit editable field set plus the
    /// optimistic-concurrency `expectedVersion`.
    ///
    /// Every editable field is [`Undefinable`], not `Option`. The distinction is
    /// the whole fix for the field-wipe defect:
    ///
    /// - **absent** → keep whatever is stored. A UI that edits one field sends one
    /// field, and must not disturb the rest. One exception: a participant's own
    /// edit that leaves `staying` out resets it to `in-and-out`.
    /// - **`null` or blank** → clear it. Staff keep the ability to erase a field
    /// on purpose.
    /// - **valued** → replace it.
    ///
    /// A bare `Option` cannot tell the first case from the second, and that
    /// ambiguity let the public page's three-field staying toggle erase six fields
    /// and reset a seventh.
    struct EditCheckInRequest {
        "name" => name: String,
        "location" => location: String,
        /// `null`/blank clears it (PUT-replace), exactly like `name`/`location`.
        "grid" => grid: String,
        "signalReport" => signal_report: String,
        "staying" => staying: String,
        /// An explicit `null` resets to `routine`.
        "precedence" => precedence: String,
        /// `null`/0 → none.
        "traffic" => traffic: i64,
        /// The STAFF note.
        "notes" => notes: String,
        /// The PUBLIC note; same gate as the staff note. The participant self path
        /// refuses it outright.
        "publicNote" => public_note: String,
        /// The participant self path forces it to the stored value rather than
        /// refusing it: it is not a staff-only field, it is one the participant
        /// may not CHANGE.
        "via" => via: ViaWire,
        /// Same self-path treatment as `via`.
        "relayedBy" => relayed_by: String,
    }
}

/// Why an edit was refused.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum EditCheckInError {
    /// The session is absent, or the account may do nothing in it.
    #[error(transparent)]
    Access(#[from] AccessError),
    /// The session's roster cannot change now.
    #[error(transparent)]
    Session(#[from] SessionTransitionError),
    /// Another account is editing this entry.
    #[error("the entry is locked by another account")]
    LockHeld {
        /// The callsign of whoever holds the lock.
        holder_callsign: String,
    },
    /// A field did not parse.
    #[error(transparent)]
    Field(#[from] CheckInFieldError),
    /// Not this caller's entry to edit, or a field they may not change.
    #[error("not this caller's to change")]
    Forbidden,
    /// The entry changed since the caller read it.
    #[error("the entry changed since it was read")]
    StaleVersion,
    /// A read or the write failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// The edit stands, and the step after it panicked.
    #[error(transparent)]
    PostCommit(#[from] PostCommitPanicked),
}

/// Edits a check-in on a live session.
#[derive(Clone)]
pub(crate) struct EditCheckIn {
    pub(crate) access: SessionAccess,
    pub(crate) session_events: Arc<dyn SessionEventStore + Send + Sync>,
    pub(crate) session_writes: Arc<dyn SessionWriteStore + Send + Sync>,
    pub(crate) session_locks: Arc<SessionLocks>,
    pub(crate) clock: Arc<dyn Clock + Send + Sync>,
    pub(crate) post_commit: PostCommit,
}

// The editable slice of the stored roster entry a PARTIAL staff edit resolves an
// omitted field against, so the staff arm takes its stored values through ONE
// exhaustive `RosterEntry` destructure instead of independent
// `stored.and_then(|e| e.field)` reads that a new field could never break.
#[derive(Clone, Copy)]
struct StoredEditable<'a> {
    name: Option<&'a Name>,
    location: Option<&'a Location>,
    grid: Option<&'a Grid>,
    signal_report: Option<&'a SignalReport>,
    staying: StayingStatus,
    precedence: Precedence,
    traffic: Option<TrafficCount>,
    notes: Option<&'a Note>,
    public_note: Option<&'a Note>,
    /// Joins `CheckinUpdated`, so a partial body that omits it must resolve to
    /// the STORED value or the edit writes it away.
    via: Option<&'a Via>,
    /// Same reason as `via`.
    relayed_by: Option<&'a Callsign>,
}

// Every field `checkin.updated` carries, as the edit leaves them.
struct EditedFields {
    callsign: Callsign,
    name: Option<Name>,
    location: Option<Location>,
    grid: Option<Grid>,
    signal_report: Option<SignalReport>,
    staying: StayingStatus,
    precedence: Precedence,
    traffic: Option<TrafficCount>,
    notes: Option<Note>,
    public_note: Option<Note>,
    via: Option<Via>,
    relayed_by: Option<Callsign>,
}

impl EditCheckIn {
    /// Applies the edit and returns the caller's role. In order:
    /// 1. The caller holds `SelfCheckIn`, the floor every role holds, so an absent
    ///    session is reported before a refusal. Who may edit WHAT is decided in 5.
    /// 2. `ensure_writable`: a closed or paused session's roster is frozen.
    /// 3. A DIFFERENT account holding a valid lease refuses the edit (the NORMAL
    ///    collision, caught proactively). Caller-holds or no-valid-lease → proceed.
    /// 4. The stored entry is read, for a caller who is not staff or a body that
    ///    leaves a field out.
    /// 5. The fields: staff (`EditCheckIn`) every one, a Relay three on an entry it
    ///    logged, a participant `staying` on their own entry.
    /// 6. Version CAS inside the seq-serialized append txn: a mismatch appends
    ///    nothing (the RARE lock-expiry race — the CAS is the real correctness
    ///    authority, the lock is advisory).
    ///
    /// An applied edit is published after its commit.
    pub(crate) async fn edit(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        account_id: Uuid,
        request: EditCheckInRequest,
    ) -> Result<Role, EditCheckInError> {
        // Gate on the rank-0 floor so the session load still 404s-before-403; the
        // staff-vs-self BRANCH is decided below by whether the caller holds `EditCheckIn`.
        let (session, role) = self
            .access
            .authorize_session_role(session_id, account_id, Capability::SelfCheckIn)
            .await?;
        session_sm::ensure_writable(session.lifecycle, session.control_state)?;

        let now = self.clock.now_epoch_millis();
        // A DIFFERENT account's valid lease blocks the NORMAL collision proactively;
        // the CAS below is the real authority.
        if let Some((holder_id, holder_callsign)) =
            self.session_locks.holder(session_id, check_in_id, now)
            && holder_id != account_id
        {
            return Err(EditCheckInError::LockHeld { holder_callsign });
        }

        let is_staff = role_has(role, Capability::EditCheckIn);
        // Resolving an ABSENT field to "keep what is stored" needs the current
        // entry, so a PARTIAL body pays for a fold. The detail modal sends every
        // editable field, so the staff hot path folds only when it has to.
        let stored = if !is_staff || request.is_partial() {
            let events = self.session_events.events_since(session_id, 0).await?;
            replay(&events, 0)
                .roster
                .into_iter()
                .find(|e| e.check_in_id == check_in_id)
        } else {
            None
        };

        let edited = if is_staff {
            Self::staff_edit(&request, stored.as_ref(), &session)?
        } else if let Some(entry) = stored.as_ref().filter(|e| {
            role_has(role, Capability::LogCheckIn)
                && logged_check_in(e.source, e.added_by, account_id)
        }) {
            Self::relay_edit(&request, entry, &session)?
        } else {
            // An entry that is not theirs, or absent, is a 403, never a leak.
            let entry = stored
                .as_ref()
                .filter(|e| owns_check_in(e.source, e.added_by, account_id))
                .ok_or(EditCheckInError::Forbidden)?;
            Self::own_edit(&request, entry)?
        };

        let updated_event = match self
            .session_writes
            .edit_check_in(CheckInEdit {
                session_id,
                check_in_id,
                expected_version: request.expected_version,
                callsign: &edited.callsign,
                name: edited.name.as_ref(),
                location: edited.location.as_ref(),
                grid: edited.grid.as_ref(),
                signal_report: edited.signal_report.as_ref(),
                staying: edited.staying,
                precedence: edited.precedence,
                traffic: edited.traffic,
                notes: edited.notes.as_ref(),
                public_note: edited.public_note.as_ref(),
                via: edited.via.as_ref(),
                relayed_by: edited.relayed_by.as_ref(),
                actor_id: Some(account_id),
                at_millis: now,
            })
            .await?
        {
            EditCheckInOutcome::Applied(event) => event,
            // The CAS lost (a lock-expiry race, or a stale client) — no append; the
            // loser reconciles against the version it already holds.
            EditCheckInOutcome::StaleVersion => return Err(EditCheckInError::StaleVersion),
            EditCheckInOutcome::NotLive => {
                return Err(SessionTransitionError::AlreadyClosed.into());
            }
            EditCheckInOutcome::Missing => return Err(AccessError::NotFound.into()),
        };
        tracing::info!(
            account_id = %account_id,
            net_session_id = %session_id,
            "net session check-in edited"
        );

        // POST-COMMIT publish (the repo already committed the CAS-guarded append):
        // notify-only, so a rolled-back edit never broadcasts.
        self.post_commit
            .publish_after_commit(session_id, vec![updated_event])
            .await?;
        Ok(role)
    }

    // Staff path. `EditCheckIn` is the Logger floor, which also covers the
    // report's `EditStaffFields` gate, so no second capability check. The
    // destructure is EXHAUSTIVE because `checkin.updated` carries the FULL
    // post-edit field set: a stored field this arm fails to read is WRITTEN
    // AWAY by a body that omits it. A field joins the read half only if it
    // also joins `CheckinUpdated`; `callsign` is REQUIRED on the staff body,
    // and the other `_`-bound fields are envelope or fold-owned, which an
    // edit cannot change. `roster_projection_sites.rs` reds when the dropped
    // set moves.
    fn staff_edit(
        request: &EditCheckInRequest,
        stored: Option<&RosterEntry>,
        session: &NetSessionRow,
    ) -> Result<EditedFields, EditCheckInError> {
        // EXHAUSTIVE on purpose: adding a field to `EditCheckInRequest` breaks the
        // build right here and forces the author to resolve it against `stored`
        // below, instead of letting a new field quietly rejoin the wipe set. Do not
        // "fix" a future compile error by adding `..`.
        let EditCheckInRequest {
            callsign: submitted_callsign,
            name: submitted_name,
            location: submitted_location,
            grid: submitted_grid,
            signal_report: submitted_report,
            staying: submitted_staying,
            precedence: submitted_precedence,
            traffic: submitted_traffic,
            notes: submitted_notes,
            public_note: submitted_public_note,
            via: submitted_via,
            relayed_by: submitted_relayed_by,
            expected_version: _,
        } = request;
        let stored_editable = stored.map(|entry| {
            let RosterEntry {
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
                callsign: _,
                check_in_id: _,
                added_at: _,
                added_by: _,
                added_by_callsign: _,
                added_seq: _,
                source: _,
                // Fold-owned roll-call state: set by its own events, never by an
                // edit, and `checkin.updated` carries neither.
                outcome: _,
                outcome_history: _,
                version: _,
                corrections: _,
            } = entry;
            StoredEditable {
                name: name.as_ref(),
                location: location.as_ref(),
                grid: grid.as_ref(),
                signal_report: signal_report.as_ref(),
                staying: *staying,
                precedence: *precedence,
                traffic: *traffic,
                notes: notes.as_ref(),
                public_note: public_note.as_ref(),
                via: via.as_ref(),
                relayed_by: relayed_by.as_ref(),
            }
        });
        let callsign = parse_callsign(submitted_callsign).map_err(CheckInFieldError::Callsign)?;
        let name = resolve_replace(
            submitted_name,
            stored_editable.and_then(|e| e.name),
            parse_edit_name,
        )?;
        let location = resolve_replace(
            submitted_location,
            stored_editable.and_then(|e| e.location),
            parse_edit_location,
        )?;
        let grid = resolve_replace(
            submitted_grid,
            stored_editable.and_then(|e| e.grid),
            parse_edit_grid,
        )?;
        let signal_report = resolve_replace(
            submitted_report,
            stored_editable.and_then(|e| e.signal_report),
            parse_edit_signal_report,
        )?;
        let staying = match submitted_staying {
            Undefinable::Missing => stored_editable.map(|e| e.staying).unwrap_or_default(),
            other => parse_staying(other.value().map(String::as_str))?,
        };
        // A Logger holds precedence/traffic at the same floor as `EditCheckIn`,
        // so no second gate.
        let precedence = match submitted_precedence {
            Undefinable::Missing => stored_editable.map(|e| e.precedence).unwrap_or_default(),
            Undefinable::Null => Precedence::default(),
            Undefinable::Value(token) => {
                Precedence::try_from(token.as_str()).map_err(CheckInFieldError::Precedence)?
            }
        };
        let traffic = match submitted_traffic {
            Undefinable::Missing => stored_editable.and_then(|e| e.traffic),
            Undefinable::Null => None,
            Undefinable::Value(count) => {
                parse_traffic_count(Some(*count)).map_err(CheckInFieldError::Traffic)?
            }
        };
        let notes = resolve_replace(
            submitted_notes,
            stored_editable.and_then(|e| e.notes),
            parse_edit_note,
        )?;
        let public_note = resolve_replace(
            submitted_public_note,
            stored_editable.and_then(|e| e.public_note),
            parse_edit_note,
        )?;
        // A `via` is a structured object, not text, so it cannot go through
        // `resolve_replace` and the three arms are written out. An ABSENT key
        // keeps the STORED value.
        let via = match submitted_via {
            Undefinable::Missing => stored_editable.and_then(|e| e.via).cloned(),
            Undefinable::Null => None,
            Undefinable::Value(wire) => parse_via(Some(wire), session)?,
        };
        let relayed_by = resolve_replace(
            submitted_relayed_by,
            stored_editable.and_then(|e| e.relayed_by),
            parse_edit_relayed_by,
        )?;
        Ok(EditedFields {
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
        })
    }

    // Relay path: a Relay logs check-ins but may not edit them, except to
    // set Staying, Way in and Relayed by on one it logged itself, the three
    // the phone bar cannot take at check-in. Any other field with a value is
    // a 403 on presence, as on the self path; the callsign is kept as stored.
    fn relay_edit(
        request: &EditCheckInRequest,
        entry: &RosterEntry,
        session: &NetSessionRow,
    ) -> Result<EditedFields, EditCheckInError> {
        let EditCheckInRequest {
            callsign: _,
            name: submitted_name,
            location: submitted_location,
            grid: submitted_grid,
            signal_report: submitted_report,
            staying: submitted_staying,
            precedence: submitted_precedence,
            traffic: submitted_traffic,
            notes: submitted_notes,
            public_note: submitted_public_note,
            via: submitted_via,
            relayed_by: submitted_relayed_by,
            expected_version: _,
        } = request;
        if submitted_report.has_value()
            || submitted_precedence.has_value()
            || submitted_traffic.has_value()
            || submitted_notes.has_value()
            || submitted_public_note.has_value()
            || submitted_name.has_value()
            || submitted_location.has_value()
            || submitted_grid.has_value()
        {
            return Err(EditCheckInError::Forbidden);
        }
        // EXHAUSTIVE for the self path's reason: `checkin.updated` carries the
        // FULL post-edit field set, so a field missing here is WIPED by the
        // Relay's save. `roster_projection_sites.rs` pins the dropped-arm count.
        let RosterEntry {
            callsign,
            name,
            location,
            grid,
            signal_report,
            staying: stored_staying,
            precedence,
            traffic,
            notes,
            public_note,
            via: stored_via,
            relayed_by: stored_relayed_by,
            check_in_id: _,
            added_at: _,
            added_by: _,
            added_by_callsign: _,
            added_seq: _,
            source: _,
            // Fold-owned roll-call state: set by its own events, never by an
            // edit, and `checkin.updated` carries neither.
            outcome: _,
            outcome_history: _,
            version: _,
            corrections: _,
        } = entry;
        // The three resolve as the staff arm's do: an ABSENT key keeps the
        // stored value, so the sheet's untouched Way in survives its save.
        let staying = match submitted_staying {
            Undefinable::Missing => *stored_staying,
            other => parse_staying(other.value().map(String::as_str))?,
        };
        let via = match submitted_via {
            Undefinable::Missing => stored_via.clone(),
            Undefinable::Null => None,
            Undefinable::Value(wire) => parse_via(Some(wire), session)?,
        };
        let relayed_by = resolve_replace(
            submitted_relayed_by,
            stored_relayed_by.as_ref(),
            parse_edit_relayed_by,
        )?;
        Ok(EditedFields {
            callsign: callsign.clone(),
            name: name.clone(),
            location: location.clone(),
            grid: grid.clone(),
            signal_report: signal_report.clone(),
            staying,
            precedence: *precedence,
            traffic: *traffic,
            notes: notes.clone(),
            public_note: public_note.clone(),
            via,
            relayed_by,
        })
    }

    // Self path: a participant may toggle ONLY their OWN entry's `staying`.
    fn own_edit(
        request: &EditCheckInRequest,
        entry: &RosterEntry,
    ) -> Result<EditedFields, EditCheckInError> {
        let EditCheckInRequest {
            callsign: _,
            name: _,
            location: _,
            grid: _,
            signal_report: submitted_report,
            staying: submitted_staying,
            precedence: submitted_precedence,
            traffic: submitted_traffic,
            notes: submitted_notes,
            public_note: submitted_public_note,
            via: _,
            relayed_by: _,
            expected_version: _,
        } = request;
        // Mere PRESENCE of a staff-only field is a 403. An explicit `null`
        // carries no value to refuse; the arm forces the field to the stored one
        // regardless, so it can change nothing either way.
        if submitted_report.has_value()
                || submitted_precedence.has_value()
                || submitted_traffic.has_value()
                || submitted_notes.has_value()
                // The PUBLIC note is written ABOUT a station by an operator, for
                // observers. Letting the station itself write it would put
                // unreviewed prose on an unauthenticated page under someone
                // else's editorial frame.
                || submitted_public_note.has_value()
        {
            return Err(EditCheckInError::Forbidden);
        }
        let staying = parse_staying(submitted_staying.value().map(String::as_str))?;
        // Every other field is FORCED to the entry's CURRENT value; only
        // `staying` flows from the request. `checkin.updated` carries the FULL
        // post-edit field set, so a field MISSING from this tuple is not merely
        // un-editable, it is WIPED by the participant's own staying toggle. The
        // destructure is EXHAUSTIVE so a new `RosterEntry` field fails to compile
        // HERE until a human decides whether the toggle carries it forward; the
        // cost of missing one is DESTROYED DATA. A field is carried if and only
        // if it also joins `CheckinUpdated`; the `_`-bound rest are envelope or
        // fold-owned and never rewritten. `api_self_check_in.rs` pins the
        // behaviour and `roster_projection_sites.rs` the dropped-arm count.
        let RosterEntry {
            callsign,
            name,
            location,
            grid,
            signal_report,
            precedence,
            traffic,
            notes,
            public_note,
            via,
            relayed_by,
            staying: _,
            check_in_id: _,
            added_at: _,
            added_by: _,
            added_by_callsign: _,
            added_seq: _,
            source: _,
            // Fold-owned roll-call state: set by its own events, never by an
            // edit, and `checkin.updated` carries neither.
            outcome: _,
            outcome_history: _,
            version: _,
            corrections: _,
        } = entry;
        Ok(EditedFields {
            callsign: callsign.clone(),
            name: name.clone(),
            location: location.clone(),
            grid: grid.clone(),
            signal_report: signal_report.clone(),
            staying,
            precedence: *precedence,
            traffic: *traffic,
            notes: notes.clone(),
            public_note: public_note.clone(),
            // `via` and `relayed_by` are CARRIED FORWARD, not refused: the
            // participant may not CHANGE them, but erasing them from the staying
            // toggle would destroy facts nothing else in the log records.
            via: via.clone(),
            relayed_by: relayed_by.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use netroll_domain::check_in::{
        Precedence, StayingStatus, parse_location, parse_name, parse_note, parse_signal_report,
        parse_traffic_count,
    };
    use netroll_domain::event::SessionEvent;
    use netroll_domain::fold::{ControlState, SessionLifecycle};
    use netroll_domain::net::connection::Via;
    use netroll_domain::ports::live::EditCheckInOutcome;
    use netroll_domain::profile::parse_grid;

    use super::*;
    use crate::use_cases::fakes::{
        CONNECTION, Call, ENTRY, LOGGER, NOW, OWNER, Ports, SESSION, STRANGER, WrittenEdit, call,
        fault, filled, live_session, queued, self_entry, settle, staff_entry, started,
    };
    use crate::ws::hub::{SessionHub, SessionSubscription};

    struct Bench {
        ports: Arc<Ports>,
        edit: EditCheckIn,
        socket: SessionSubscription,
    }

    impl Bench {
        fn new() -> Self {
            Self::with_step(false)
        }

        fn with_step(panics: bool) -> Self {
            let ports = Ports::new();
            let hub = Arc::new(SessionHub::new());
            Self {
                socket: hub.subscribe(SESSION),
                edit: EditCheckIn {
                    access: ports.access(),
                    session_events: ports.clone(),
                    session_writes: ports.clone(),
                    session_locks: Arc::new(SessionLocks::new()),
                    clock: ports.clone(),
                    post_commit: PostCommit::for_unit_tests(hub, ports.clone(), panics),
                },
                ports,
            }
        }

        fn granted(role: Option<Role>) -> Self {
            let bench = Self::new();
            bench.ports.authorizes_as(role);
            bench
        }

        fn reads(self, log: Vec<SessionEvent>) -> Self {
            self.ports.logs.push(Ok(log));
            self
        }

        // The write is refused as stale, so nothing after it needs a script.
        fn refuses_the_write(self) -> Self {
            self.ports.edits.push(Ok(EditCheckInOutcome::StaleVersion));
            self
        }

        async fn edit_as(
            &self,
            account_id: Uuid,
            request: EditCheckInRequest,
        ) -> Result<Role, EditCheckInError> {
            let answer = self.edit.edit(SESSION, ENTRY, account_id, request).await;
            settle().await;
            answer
        }

        // What reaches the store when `account_id` sends `request`.
        async fn written_by(&self, account_id: Uuid, request: EditCheckInRequest) -> WrittenEdit {
            assert_eq!(
                self.edit_as(account_id, request).await,
                Err(EditCheckInError::StaleVersion)
            );
            match self.ports.writes().as_slice() {
                [Call::Edit(written)] => (**written).clone(),
                other => panic!("one edit is written, not {other:?}"),
            }
        }

        fn assert_no_log_was_read(&self) {
            let calls = self.ports.calls();
            assert!(
                !calls
                    .iter()
                    .any(|call| matches!(call, Call::EventsSince(..))),
                "{calls:?}"
            );
        }

        fn assert_nothing_happened(&mut self, why: &str) {
            assert_eq!(self.ports.writes(), [], "{why}: nothing is written");
            assert_eq!(
                queued(&mut self.socket),
                Vec::<String>::new(),
                "{why}: nothing is published"
            );
        }
    }

    fn sent<T: Clone>(value: &T) -> Undefinable<T> {
        Undefinable::Value(value.clone())
    }

    fn text(value: &str) -> Undefinable<String> {
        sent(&value.to_owned())
    }

    fn unlisted(words: &str) -> Undefinable<ViaWire> {
        sent(&ViaWire::Unlisted {
            text: words.to_owned(),
        })
    }

    // A body that names no field but the ones it must.
    fn bare() -> EditCheckInRequest {
        EditCheckInRequest {
            callsign: "w5abd".to_owned(),
            expected_version: 7,
            ..EditCheckInRequest::default()
        }
    }

    fn every_field() -> EditCheckInRequest {
        EditCheckInRequest {
            callsign: "w5abd".to_owned(),
            name: text("Ada"),
            location: text("Hartford"),
            grid: text("FN31"),
            signal_report: text("59"),
            staying: text("in-and-out"),
            precedence: text("emergency"),
            traffic: sent(&2),
            notes: text("late"),
            public_note: text("mobile"),
            via: unlisted("phone patch"),
            relayed_by: text("w8def"),
            expected_version: 7,
        }
    }

    fn every_field_null() -> EditCheckInRequest {
        EditCheckInRequest {
            callsign: "w5abd".to_owned(),
            name: Undefinable::Null,
            location: Undefinable::Null,
            grid: Undefinable::Null,
            signal_report: Undefinable::Null,
            staying: Undefinable::Null,
            precedence: Undefinable::Null,
            traffic: Undefinable::Null,
            notes: Undefinable::Null,
            public_note: Undefinable::Null,
            via: Undefinable::Null,
            relayed_by: Undefinable::Null,
            expected_version: 7,
        }
    }

    // `ENTRY` as `filled` stores it, written back unchanged by `actor`.
    fn stored_by(actor: Uuid) -> WrittenEdit {
        WrittenEdit {
            session_id: SESSION,
            check_in_id: ENTRY,
            expected_version: 7,
            callsign: call("W5ABC"),
            name: parse_name("Stored Name").unwrap(),
            location: parse_location("Stored Town").unwrap(),
            grid: parse_grid("EM12").ok(),
            signal_report: parse_signal_report("57").unwrap(),
            staying: StayingStatus::StayingForComments,
            precedence: Precedence::Priority,
            traffic: parse_traffic_count(Some(4)).unwrap(),
            notes: parse_note("stored staff note").unwrap(),
            public_note: parse_note("stored public note").unwrap(),
            via: Some(Via::Connection(CONNECTION)),
            relayed_by: Some(call("W9XYZ")),
            actor_id: Some(actor),
            at_millis: NOW,
        }
    }

    // `ENTRY` with a callsign and nothing else, as `actor` writes it.
    fn empty_by(actor: Uuid) -> WrittenEdit {
        WrittenEdit {
            callsign: call("W5ABD"),
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            ..stored_by(actor)
        }
    }

    fn logged_by(account_id: Uuid) -> Vec<SessionEvent> {
        vec![started(), staff_entry(2, "W5ABC", account_id), filled(3)]
    }

    fn checked_in_by(account_id: Uuid) -> Vec<SessionEvent> {
        vec![started(), self_entry(2, "W5ABC", account_id), filled(3)]
    }

    #[tokio::test]
    async fn an_edit_on_an_absent_session_is_refused_as_absent() {
        let mut bench = Bench::new();
        bench.ports.sessions.push(Ok(None));

        let answer = bench.edit_as(LOGGER, every_field()).await;

        assert_eq!(answer, Err(AccessError::NotFound.into()));
        bench.assert_nothing_happened("absent");
    }

    #[tokio::test]
    async fn an_edit_on_a_closed_or_paused_session_is_refused_before_the_lock() {
        let mut closed = live_session();
        closed.lifecycle = SessionLifecycle::Closed;
        let mut paused = live_session();
        paused.control_state = ControlState::Stalled;
        for (row, expected) in [
            (closed, SessionTransitionError::AlreadyClosed),
            (paused, SessionTransitionError::SessionPaused),
        ] {
            for granted in [Some(Role::Logger), Some(Role::Relay), None] {
                let mut bench = Bench::new();
                bench.ports.authorizes(row.clone(), granted);
                bench
                    .edit
                    .session_locks
                    .acquire(SESSION, ENTRY, OWNER, "W1AW", NOW);

                let answer = bench.edit_as(LOGGER, bare()).await;

                assert_eq!(answer, Err(expected.into()), "{granted:?}");
                bench.assert_nothing_happened("not writable");
            }
        }
    }

    #[tokio::test]
    async fn another_accounts_lock_refuses_the_edit_before_the_log_is_read() {
        for granted in [Some(Role::Logger), Some(Role::Relay), None] {
            let mut bench = Bench::granted(granted);
            bench
                .edit
                .session_locks
                .acquire(SESSION, ENTRY, OWNER, "W1AW", NOW);

            let answer = bench
                .edit_as(
                    LOGGER,
                    EditCheckInRequest {
                        callsign: "!!".to_owned(),
                        ..bare()
                    },
                )
                .await;

            let expected = EditCheckInError::LockHeld {
                holder_callsign: "W1AW".to_owned(),
            };
            assert_eq!(answer, Err(expected), "{granted:?}");
            bench.assert_no_log_was_read();
            bench.assert_nothing_happened("locked");
        }
    }

    #[tokio::test]
    async fn the_callers_own_lock_and_one_that_ran_out_do_not_refuse() {
        for (holder, taken_at) in [(LOGGER, NOW), (OWNER, NOW - 3_600_000)] {
            let bench = Bench::granted(Some(Role::Logger)).refuses_the_write();
            bench
                .edit
                .session_locks
                .acquire(SESSION, ENTRY, holder, "W1AW", taken_at);

            let written = bench.written_by(LOGGER, every_field()).await;

            assert_eq!(written.callsign, call("W5ABD"));
        }
    }

    #[tokio::test]
    async fn the_lock_check_and_the_write_share_one_reading_of_the_clock() {
        let bench = Bench::granted(Some(Role::Logger)).refuses_the_write();

        let written = bench.written_by(LOGGER, every_field()).await;

        assert_eq!(written.at_millis, NOW);
        assert_eq!(bench.ports.clock_reads(), 1);
    }

    #[tokio::test]
    async fn each_field_staff_get_wrong_is_refused_by_name() {
        use CheckInFieldError as F;
        type Change = fn(&mut EditCheckInRequest);
        type Refusal = fn(&F) -> bool;
        let cases: [(Change, Refusal); 13] = [
            (
                |r| r.callsign = "!!".to_owned(),
                |e| matches!(e, F::Callsign(_)),
            ),
            (|r| r.name = text(&long()), |e| matches!(e, F::Name(_))),
            (
                |r| r.location = text(&long()),
                |e| matches!(e, F::Location(_)),
            ),
            (|r| r.grid = text("!!"), |e| matches!(e, F::Grid(_))),
            (
                |r| r.signal_report = text(&long()),
                |e| matches!(e, F::SignalReport(_)),
            ),
            (|r| r.staying = text("nope"), |e| matches!(e, F::Staying(_))),
            (
                |r| r.precedence = text("nope"),
                |e| matches!(e, F::Precedence(_)),
            ),
            (|r| r.traffic = sent(&-1), |e| matches!(e, F::Traffic(_))),
            (|r| r.notes = text(&long()), |e| matches!(e, F::Note(_))),
            (
                |r| r.public_note = text(&long()),
                |e| matches!(e, F::Note(_)),
            ),
            (|r| r.via = unlisted(" "), |e| matches!(e, F::Via(_))),
            (
                |r| {
                    r.via = sent(&ViaWire::Connection {
                        connection_id: ENTRY,
                    });
                },
                |e| matches!(e, F::UnknownConnection),
            ),
            (
                |r| r.relayed_by = text("!!"),
                |e| matches!(e, F::RelayedBy(_)),
            ),
        ];
        for (index, (change, is_expected)) in cases.into_iter().enumerate() {
            let mut bench = Bench::granted(Some(Role::Logger));
            let mut request = every_field();
            change(&mut request);

            match bench.edit_as(LOGGER, request).await {
                Err(EditCheckInError::Field(field)) if is_expected(&field) => {}
                other => panic!("case {index}: {other:?}"),
            }
            bench.assert_nothing_happened("a field is wrong");
        }
    }

    fn long() -> String {
        "x".repeat(3_000)
    }

    #[tokio::test]
    async fn a_full_staff_edit_is_written_as_sent_and_reads_no_log() {
        let bench = Bench::granted(Some(Role::Logger)).refuses_the_write();

        let written = bench.written_by(LOGGER, every_field()).await;

        assert_eq!(
            written,
            WrittenEdit {
                callsign: call("W5ABD"),
                name: parse_name("Ada").unwrap(),
                location: parse_location("Hartford").unwrap(),
                grid: parse_grid("FN31").ok(),
                signal_report: parse_signal_report("59").unwrap(),
                staying: StayingStatus::InAndOut,
                precedence: Precedence::Emergency,
                traffic: parse_traffic_count(Some(2)).unwrap(),
                notes: parse_note("late").unwrap(),
                public_note: parse_note("mobile").unwrap(),
                via: Some(Via::Unlisted("phone patch".to_owned())),
                relayed_by: Some(call("W8DEF")),
                ..stored_by(LOGGER)
            }
        );
        bench.assert_no_log_was_read();
    }

    #[tokio::test]
    async fn a_staff_edit_that_sends_null_or_blank_clears_the_field() {
        let blank = || text("  ");
        let blanks = EditCheckInRequest {
            name: blank(),
            location: blank(),
            grid: blank(),
            signal_report: blank(),
            notes: blank(),
            public_note: blank(),
            relayed_by: blank(),
            traffic: sent(&0),
            ..every_field_null()
        };
        for request in [every_field_null(), blanks] {
            let bench = Bench::granted(Some(Role::Logger)).refuses_the_write();

            let written = bench.written_by(LOGGER, request).await;

            assert_eq!(written, empty_by(LOGGER));
        }
    }

    #[tokio::test]
    async fn a_staff_edit_keeps_every_field_it_does_not_send() {
        let bench = Bench::granted(Some(Role::Logger))
            .reads(logged_by(OWNER))
            .refuses_the_write();

        let written = bench.written_by(LOGGER, bare()).await;

        assert_eq!(
            written,
            WrittenEdit {
                callsign: call("W5ABD"),
                ..stored_by(LOGGER)
            }
        );
    }

    #[tokio::test]
    async fn one_field_left_out_of_a_staff_edit_is_enough_to_read_the_log() {
        let bench = Bench::granted(Some(Role::Logger))
            .reads(logged_by(OWNER))
            .refuses_the_write();

        let written = bench
            .written_by(
                LOGGER,
                EditCheckInRequest {
                    notes: Undefinable::Missing,
                    ..every_field()
                },
            )
            .await;

        assert_eq!(written.notes, stored_by(LOGGER).notes);
        assert_eq!(written.public_note, parse_note("mobile").unwrap());
    }

    #[tokio::test]
    async fn a_null_in_a_partial_staff_edit_clears_what_is_stored() {
        let bench = Bench::granted(Some(Role::Logger))
            .reads(logged_by(OWNER))
            .refuses_the_write();

        let written = bench
            .written_by(
                LOGGER,
                EditCheckInRequest {
                    notes: Undefinable::Missing,
                    ..every_field_null()
                },
            )
            .await;

        assert_eq!(
            written,
            WrittenEdit {
                notes: stored_by(LOGGER).notes,
                ..empty_by(LOGGER)
            }
        );
    }

    #[tokio::test]
    async fn a_partial_staff_edit_of_an_entry_that_is_gone_is_left_to_the_store() {
        let bench = Bench::granted(Some(Role::Logger))
            .reads(vec![started()])
            .refuses_the_write();

        let written = bench.written_by(LOGGER, bare()).await;

        assert_eq!(written, empty_by(LOGGER));
    }

    #[tokio::test]
    async fn a_relay_changes_three_fields_of_what_it_logged_and_keeps_the_rest() {
        let bench = Bench::granted(Some(Role::Relay))
            .reads(logged_by(LOGGER))
            .refuses_the_write();

        let written = bench
            .written_by(
                LOGGER,
                EditCheckInRequest {
                    staying: text("in-and-out"),
                    via: unlisted("phone patch"),
                    relayed_by: text("w8def"),
                    ..bare()
                },
            )
            .await;

        assert_eq!(
            written,
            WrittenEdit {
                staying: StayingStatus::InAndOut,
                via: Some(Via::Unlisted("phone patch".to_owned())),
                relayed_by: Some(call("W8DEF")),
                ..stored_by(LOGGER)
            }
        );
    }

    #[tokio::test]
    async fn a_relays_edit_keeps_what_it_does_not_send_and_clears_what_it_nulls() {
        let kept = Bench::granted(Some(Role::Relay))
            .reads(logged_by(LOGGER))
            .refuses_the_write();
        assert_eq!(kept.written_by(LOGGER, bare()).await, stored_by(LOGGER));

        let cleared = Bench::granted(Some(Role::Relay))
            .reads(logged_by(LOGGER))
            .refuses_the_write();
        assert_eq!(
            cleared.written_by(LOGGER, every_field_null()).await,
            WrittenEdit {
                staying: StayingStatus::InAndOut,
                via: None,
                relayed_by: None,
                ..stored_by(LOGGER)
            },
            "a null in a field a Relay may not change is no change"
        );
    }

    #[tokio::test]
    async fn a_relay_may_send_no_other_field_with_a_value() {
        let cases: [fn(&mut EditCheckInRequest); 8] = [
            |r| r.name = text("Ada"),
            |r| r.location = text("Hartford"),
            |r| r.grid = text("FN31"),
            |r| r.signal_report = text("59"),
            |r| r.precedence = text("emergency"),
            |r| r.traffic = sent(&2),
            |r| r.notes = text("late"),
            |r| r.public_note = text("mobile"),
        ];
        for (index, change) in cases.into_iter().enumerate() {
            let mut bench = Bench::granted(Some(Role::Relay)).reads(logged_by(LOGGER));
            // A field that does not parse is found only after the refusal.
            let mut request = EditCheckInRequest {
                staying: text("nope"),
                ..bare()
            };
            change(&mut request);

            let answer = bench.edit_as(LOGGER, request).await;

            assert_eq!(answer, Err(EditCheckInError::Forbidden), "case {index}");
            bench.assert_nothing_happened("a field a Relay may not send");
        }
    }

    #[tokio::test]
    async fn each_field_a_relay_gets_wrong_is_refused_by_name() {
        use CheckInFieldError as F;
        type Change = fn(&mut EditCheckInRequest);
        type Refusal = fn(&F) -> bool;
        let cases: [(Change, Refusal); 3] = [
            (|r| r.staying = text("nope"), |e| matches!(e, F::Staying(_))),
            (|r| r.via = unlisted(" "), |e| matches!(e, F::Via(_))),
            (
                |r| r.relayed_by = text("!!"),
                |e| matches!(e, F::RelayedBy(_)),
            ),
        ];
        for (index, (change, is_expected)) in cases.into_iter().enumerate() {
            let mut bench = Bench::granted(Some(Role::Relay)).reads(logged_by(LOGGER));
            let mut request = bare();
            change(&mut request);

            match bench.edit_as(LOGGER, request).await {
                Err(EditCheckInError::Field(field)) if is_expected(&field) => {}
                other => panic!("case {index}: {other:?}"),
            }
            bench.assert_nothing_happened("a field is wrong");
        }
    }

    #[tokio::test]
    async fn a_participant_changes_only_whether_they_stay() {
        let bench = Bench::granted(None)
            .reads(checked_in_by(STRANGER))
            .refuses_the_write();

        let written = bench
            .written_by(
                STRANGER,
                EditCheckInRequest {
                    name: text("Ada"),
                    location: text("Hartford"),
                    grid: text("FN31"),
                    via: unlisted("phone patch"),
                    relayed_by: text("w8def"),
                    staying: text("in-and-out"),
                    ..bare()
                },
            )
            .await;

        assert_eq!(
            written,
            WrittenEdit {
                staying: StayingStatus::InAndOut,
                ..stored_by(STRANGER)
            }
        );
    }

    #[tokio::test]
    async fn a_participants_edit_that_leaves_staying_out_resets_it() {
        for request in [bare(), every_field_null()] {
            let bench = Bench::granted(None)
                .reads(checked_in_by(STRANGER))
                .refuses_the_write();

            let written = bench.written_by(STRANGER, request).await;

            assert_eq!(
                written,
                WrittenEdit {
                    staying: StayingStatus::InAndOut,
                    ..stored_by(STRANGER)
                }
            );
        }
    }

    #[tokio::test]
    async fn a_participant_may_send_no_staff_field_with_a_value() {
        let cases: [fn(&mut EditCheckInRequest); 5] = [
            |r| r.signal_report = text("59"),
            |r| r.precedence = text("emergency"),
            |r| r.traffic = sent(&2),
            |r| r.notes = text("late"),
            |r| r.public_note = text("mobile"),
        ];
        for (index, change) in cases.into_iter().enumerate() {
            let mut bench = Bench::granted(None).reads(checked_in_by(STRANGER));
            let mut request = EditCheckInRequest {
                staying: text("nope"),
                ..bare()
            };
            change(&mut request);

            let answer = bench.edit_as(STRANGER, request).await;

            assert_eq!(answer, Err(EditCheckInError::Forbidden), "case {index}");
            bench.assert_nothing_happened("a staff field");
        }
    }

    #[tokio::test]
    async fn a_participants_staying_that_does_not_parse_is_refused_by_name() {
        let mut bench = Bench::granted(None).reads(checked_in_by(STRANGER));

        let answer = bench
            .edit_as(
                STRANGER,
                EditCheckInRequest {
                    staying: text("nope"),
                    ..bare()
                },
            )
            .await;

        assert!(matches!(
            answer,
            Err(EditCheckInError::Field(CheckInFieldError::Staying(_)))
        ));
        bench.assert_nothing_happened("staying");
    }

    #[tokio::test]
    async fn an_entry_that_is_not_the_callers_is_refused() {
        for (role, log) in [
            (Some(Role::Relay), logged_by(OWNER)),
            (Some(Role::Relay), checked_in_by(OWNER)),
            (Some(Role::Relay), vec![started()]),
            (None, checked_in_by(OWNER)),
            (None, logged_by(STRANGER)),
            (None, vec![started()]),
        ] {
            let mut bench = Bench::granted(role).reads(log);

            let answer = bench
                .edit_as(
                    STRANGER,
                    EditCheckInRequest {
                        staying: text("nope"),
                        ..bare()
                    },
                )
                .await;

            assert_eq!(answer, Err(EditCheckInError::Forbidden), "{role:?}");
            bench.assert_nothing_happened("not theirs");
        }
    }

    #[tokio::test]
    async fn a_relays_own_self_check_in_is_edited_as_a_participants() {
        let bench = Bench::granted(Some(Role::Relay))
            .reads(checked_in_by(STRANGER))
            .refuses_the_write();

        let written = bench
            .written_by(
                STRANGER,
                EditCheckInRequest {
                    via: unlisted("phone patch"),
                    ..bare()
                },
            )
            .await;

        assert_eq!(written.via, Some(Via::Connection(CONNECTION)));
        assert_eq!(written.staying, StayingStatus::InAndOut);
    }

    #[tokio::test]
    async fn a_write_the_store_did_not_apply_is_refused_and_not_published() {
        for (outcome, expected) in [
            (
                EditCheckInOutcome::StaleVersion,
                EditCheckInError::StaleVersion,
            ),
            (
                EditCheckInOutcome::NotLive,
                SessionTransitionError::AlreadyClosed.into(),
            ),
            (EditCheckInOutcome::Missing, AccessError::NotFound.into()),
        ] {
            let mut bench = Bench::granted(Some(Role::Logger));
            bench.ports.edits.push(Ok(outcome));

            assert_eq!(bench.edit_as(LOGGER, every_field()).await, Err(expected));

            assert_eq!(bench.ports.writes().len(), 1);
            assert_eq!(queued(&mut bench.socket), Vec::<String>::new());
        }
    }

    #[tokio::test]
    async fn an_applied_edit_is_published_and_answers_with_the_role() {
        let mut bench = Bench::granted(Some(Role::Logger));
        bench
            .ports
            .edits
            .push(Ok(EditCheckInOutcome::Applied(filled(3))));
        bench.ports.logs.push(Ok(logged_by(OWNER)));

        assert_eq!(bench.edit_as(LOGGER, every_field()).await, Ok(Role::Logger));

        assert_eq!(queued(&mut bench.socket), ["event 3", "next 3"]);
    }

    #[tokio::test]
    async fn a_step_that_panics_after_the_write_is_reported() {
        let bench = Bench::with_step(true);
        bench.ports.authorizes_as(Some(Role::Logger));
        bench
            .ports
            .edits
            .push(Ok(EditCheckInOutcome::Applied(filled(3))));

        let answer = bench.edit_as(LOGGER, every_field()).await;

        assert_eq!(answer, Err(PostCommitPanicked.into()));
        assert_eq!(bench.ports.writes().len(), 1, "the edit stands");
    }

    #[tokio::test]
    async fn a_failed_read_of_the_entry_and_a_failed_write_are_reported() {
        let mut unread = Bench::granted(Some(Role::Logger));
        unread.ports.logs.push(Err(fault()));
        assert_eq!(unread.edit_as(LOGGER, bare()).await, Err(fault().into()));
        unread.assert_nothing_happened("the entry is unread");

        let mut unwritten = Bench::granted(Some(Role::Logger));
        unwritten.ports.edits.push(Err(fault()));
        assert_eq!(
            unwritten.edit_as(LOGGER, every_field()).await,
            Err(fault().into())
        );
        assert_eq!(queued(&mut unwritten.socket), Vec::<String>::new());
    }
}
