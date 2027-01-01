// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Deterministic fold/replay of a session's ordered event log into state.
//!
//! A TOTAL, panic-free PROJECTION that never rejects an ordering: scalars are
//! last-write-wins in `seq` order, the roster appends with dedupe by
//! `check_in_id`, and command-side legality lives in `session_sm.rs`, not here.

use std::collections::BTreeMap;

use uuid::Uuid;

use crate::callsign::Callsign;
use crate::check_in::{
    CheckInSource, Location, Name, Note, Precedence, SignalReport, StayingStatus, TrafficCount,
};
use crate::event::{SessionEvent, SessionEventBody};
use crate::net::connection::Via;
use crate::net::wire::NetConnectionWire;
use crate::profile::Grid;

/// Which editable field a [`Correction`] annotates. Wire form is
/// the lowercase-kebab token the adapter/frontend key the amber
/// annotation on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionField {
    /// The base callsign was corrected.
    Callsign,
    /// The operator name was set/changed/cleared.
    Name,
    /// The free-text location was set/changed/cleared.
    Location,
    /// The Maidenhead grid was set/changed/cleared. Distinct from
    /// [`CorrectionField::Location`]: correcting a mis-heard grid is a different
    /// audit fact from correcting a mis-typed town name.
    Grid,
    /// The signal report was set/changed/cleared.
    SignalReport,
    /// The staying status was toggled.
    Staying,
    /// The traffic/emergency precedence was changed.
    Precedence,
    /// The traffic count was set/changed/cleared.
    Traffic,
    /// The way the station came in on was set/changed/cleared. A `via` is a
    /// corrected MIS-ENTRY — "she was on the repeater, not HF" — not running
    /// commentary, so unlike the note pair it DOES derive an annotation.
    Via,
    /// The relaying station was set/changed/cleared. Like
    /// [`CorrectionField::Via`] and unlike the note pair, this is a corrected
    /// MIS-ENTRY — "it was W1ABC who relayed her, not W1ABD" — not running
    /// commentary, so it DOES derive an annotation.
    RelayedBy,
}

impl CorrectionField {
    /// The stable lowercase-kebab wire/storage token.
    pub fn as_str(self) -> &'static str {
        match self {
            CorrectionField::Callsign => "callsign",
            CorrectionField::Name => "name",
            CorrectionField::Location => "location",
            CorrectionField::Grid => "grid",
            CorrectionField::SignalReport => "signal-report",
            CorrectionField::Staying => "staying",
            CorrectionField::Precedence => "precedence",
            CorrectionField::Traffic => "traffic",
            CorrectionField::Via => "via",
            CorrectionField::RelayedBy => "relayedBy",
        }
    }
}

/// One side of a [`Correction`], in the form the surface that renders it reads.
///
/// Nine of the ten fields a correction can name are values the fold can already
/// render as text. `via` is not: it is a connection UUID, and turning one into a
/// label needs the session's frozen connection SET — which the fold has never
/// seen and cannot be handed without changing `replay`'s signature at every one
/// of its call sites.
///
/// So the fold carries the STRUCTURED value for that one field and the
/// projection resolves it, and this sum type is what makes the projection unable
/// to forget: a consumer cannot reach for a `String` and silently print a UUID
/// on a surface. There is no `as_str`, deliberately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorrectionValue {
    /// A value the fold could already render for a reader.
    Text(String),
    /// A `via`, which becomes a label only against the session's connections.
    Via(Via),
}

/// One field correction, DERIVED by the fold when a `checkin.updated` changes a
/// field. A pure, deterministic, replayable projection —
/// NEVER stored in the event payload, so it reconstructs identically on any
/// replay/resume. `from`/`to` are what the surface renders (`None` = the
/// field was absent on that side); `at` is the editing event's `at` (epoch
/// millis).
///
/// `from`/`to` are [`CorrectionValue`] rather than `String`, for the one field
/// whose display form the fold cannot compute; everything else arrives as
/// [`CorrectionValue::Text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correction {
    /// Which editable field changed.
    pub field: CorrectionField,
    /// The prior value, or `None` when it was absent.
    pub from: Option<CorrectionValue>,
    /// The new value, or `None` when cleared.
    pub to: Option<CorrectionValue>,
    /// When the correction happened, epoch millis (the editing event's `at`).
    pub at: u64,
}

/// The projected lifecycle value of a session.
///
/// This is the fold's projection target only. The *guard* state machine that
/// decides which transitions are legal (scheduled → live → closed, rejecting
/// illegal ones) is `session_sm.rs`; this enum carries no legality
/// meaning on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionLifecycle {
    /// Not yet started — the default before any `session.started` is folded.
    #[default]
    Scheduled,
    /// Started and running.
    Live,
    /// Closed.
    Closed,
}

/// The projected control status of a session: the ORTHOGONAL second axis on top
/// of [`SessionLifecycle`], NEVER a repurposed lifecycle value.
///
/// A `Live` session is independently `Active` or `Stalled`. `Active` means
/// the single active NCS's presence is fresh; `Stalled` means their presence
/// dropped past the threshold and nobody is running the net right now (the
/// session has NOT closed). Wire form is lowercase-kebab: `active`,
/// `stalled`. Defaults to `Active` — a fresh/legacy field-less session is active.
///
/// Like [`SessionLifecycle`] this enum is the fold's projection target only; the
/// GUARD deciding which control transitions are legal is `session_sm.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControlState {
    /// The active NCS is present; the net is running normally.
    #[default]
    Active,
    /// The active NCS's presence dropped; the net is paused pending resume,
    /// claim, or auto-close.
    Stalled,
}

impl ControlState {
    /// The stable lowercase-kebab wire/storage token — the single source
    /// of truth the adapter's `control_state` column persists.
    pub fn as_str(self) -> &'static str {
        match self {
            ControlState::Active => "active",
            ControlState::Stalled => "stalled",
        }
    }
}

/// What happened when net control called a station in the current round.
///
/// `None` on a [`RosterEntry`] means the station has not been called this round;
/// there is deliberately no `None` variant here, so "no outcome" has exactly one
/// representation. Wire form is lowercase-kebab: `worked`, `no-answer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StationOutcome {
    /// Net control worked the station.
    Worked,
    /// The station did not answer. `attempts` is how many times it was called
    /// without an answer this round, computed by the command and stored as given
    /// so replay never has to count.
    NoAnswer {
        /// No-answers this round; at least 1.
        attempts: u8,
    },
}

impl StationOutcome {
    /// The stable lowercase-kebab wire/storage token.
    pub fn as_str(self) -> &'static str {
        match self {
            StationOutcome::Worked => "worked",
            StationOutcome::NoAnswer { .. } => "no-answer",
        }
    }
}

/// Whether a station was worked in any round of the session: its current
/// outcome or any earlier round's outcome is [`StationOutcome::Worked`].
///
/// The ONLY statement of that rule. `worked` is never stored; every surface that
/// carries it calls this, so a later round's no-answer cannot un-work a station
/// on one surface while another still shows it worked.
pub fn worked_in_any_round(
    outcome: Option<StationOutcome>,
    outcome_history: &[(u32, StationOutcome)],
) -> bool {
    outcome == Some(StationOutcome::Worked)
        || outcome_history
            .iter()
            .any(|(_, past)| *past == StationOutcome::Worked)
}

/// A station's outcome in each round it was called, oldest first: the earlier
/// rounds' `outcome_history` as the fold keeps it, then `(current_round,
/// outcome)` when the current round has an outcome.
///
/// The ONLY statement of that rule, so every export surface lists the same
/// rounds. Nothing sorts the result: applied rounds strictly increase, so history
/// never holds a round at or past the current one and the order is the fold's. A
/// round the station was never called in contributes nothing.
pub fn outcomes_by_round(
    outcome: Option<StationOutcome>,
    outcome_history: &[(u32, StationOutcome)],
    current_round: u32,
) -> Vec<(u32, StationOutcome)> {
    outcome_history
        .iter()
        .copied()
        .chain(outcome.map(|current| (current_round, current)))
        .collect()
}

/// The projected ROSTER ORDERING MODE of a session — the
/// standing operator intent the NCS toggles, folded from `roster.order-mode-set`
/// (REPLACE, last-write-wins). Wire form is lowercase-kebab: `manual`,
/// `worked-sink`. Defaults to `Manual`, so every session recorded before the
/// mode existed, and every new one, folds to that behaviour.
///
/// **This value is INERT inside [`fold`]**: no arm reads it and no arm sorts on
/// it, so [`SessionState::roster`] (the base order) changes only by recorded
/// `roster.reordered` permutations, which replay identically forever. The mode
/// is read on the way OUT, by [`roster_view`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RosterOrderMode {
    /// The shipped behaviour: the view is the base order, which changes only
    /// when the NCS issues an explicit reorder command. A cursor move or a new
    /// check-in leaves it alone.
    #[default]
    Manual,
    /// While the session is live, the view lists stations worked THIS round
    /// below the rest; the base order is never rewritten, so a new round or a
    /// cleared outcome puts a station straight back in its slot.
    WorkedSink,
}

impl RosterOrderMode {
    /// The stable lowercase-kebab wire/storage token — the single source
    /// of truth the event payload persists and the HTTP surface validates.
    pub fn as_str(self) -> &'static str {
        match self {
            RosterOrderMode::Manual => "manual",
            RosterOrderMode::WorkedSink => "worked-sink",
        }
    }
}

/// Rejects a token outside the [`RosterOrderMode`] vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterOrderModeParseError;

impl core::fmt::Display for RosterOrderModeParseError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("unrecognized roster order mode token")
    }
}

impl TryFrom<&str> for RosterOrderMode {
    type Error = RosterOrderModeParseError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "manual" => Ok(RosterOrderMode::Manual),
            "worked-sink" => Ok(RosterOrderMode::WorkedSink),
            _ => Err(RosterOrderModeParseError),
        }
    }
}

/// One station on the live roster, projected from a `checkin.added` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterEntry {
    /// The stable check-in id the fold dedupes on.
    pub check_in_id: Uuid,
    /// The validated, normalized base call.
    pub callsign: Callsign,
    /// When the check-in was added, epoch millis (the event's `at`).
    pub added_at: u64,
    /// The account that added it, if any (the event's `actor_id`). For a
    /// self-sourced entry this is the participant's OWN account — the ownership
    /// handle [`crate::authz::owns_check_in`] reads.
    pub added_by: Option<Uuid>,
    /// The `seq` of the `checkin.added` that created this entry —
    /// the third envelope fact beside `added_at` (the event's `at`) and
    /// `added_by` (its `actor_id`).
    ///
    /// It exists so a historical surface can ask what the connection set looked
    /// like WHEN this station checked in — [`SessionState::connections_at`] —
    /// because a worked station reports the frequency it was
    /// worked on, and a net that QSYs afterwards must not rewrite it.
    ///
    /// Never projected onto any wire: a log cursor is not a fact about the
    /// station, and every projection site `_`-binds it with that reason.
    pub added_seq: u64,
    /// Who created this entry — `staff` or `self`. Defaults to
    /// [`CheckInSource::Staff`] for a historical field-less add (additive-compat).
    /// Public provenance (crosses the public wire), not PII — the redacted public
    /// roster carries `source` but never `added_by`.
    pub source: CheckInSource,
    /// The mode-shaped signal report, if any.
    pub signal_report: Option<SignalReport>,
    /// Whether the station stays for comments or is in-and-out; defaults to
    /// `in-and-out` for a field-less event.
    pub staying: StayingStatus,
    /// The operator name. Set at `checkin.added` from the per-net roster-memory
    /// prefill, via an edit, or by a late callbook answer (`checkin.enriched`)
    /// while still empty; `None` when none supplied one.
    pub name: Option<Name>,
    /// The free-text location. Set at `checkin.added` from the roster-memory
    /// prefill, via an edit, or by a late callbook answer while still empty;
    /// `None` otherwise.
    pub location: Option<Location>,
    /// The Maidenhead grid locator. Deliberately SEPARATE from
    /// [`RosterEntry::location`]: that field is a free-text place name a human
    /// reads ("Hartford, CT"), this one is a machine-meaningful locator the
    /// `profile::parse_grid` grammar validates and canonicalizes (`"FN31pr"`). An
    /// operator may record either, both, or neither. `None` for every entry
    /// recorded before the field existed.
    pub grid: Option<Grid>,
    /// The traffic/emergency precedence; defaults to `Routine`
    /// at `checkin.added`, replaced by an edit.
    pub precedence: Precedence,
    /// The optional declared traffic count; `None` at add.
    pub traffic: Option<TrafficCount>,
    /// The per-station STAFF note, set via an edit; `None` at
    /// add. REPLACE semantics; derives NO correction (it is running commentary).
    ///
    /// The OPERATOR-PRIVATE half of a split pair: it crosses the owner surfaces
    /// and the operator's own exports, and it is redacted from every public
    /// projection exactly as
    /// before. `public_note` beside it is the half the observer reads.
    ///
    /// **The PERSISTED payload key is still `notes`, and that is deliberate.**
    /// Renaming it to `staff_note` would have forced either a decode alias on
    /// every historical `checkin.updated` event or a backfill of an append-only
    /// log — and, done carelessly, would have BLANKED every note written before
    /// the split rather than migrating it. Notes authored under the old
    /// assumption are private, so the encoding that makes that fall out by
    /// construction is the one that ships: the key stays, and its MEANING is
    /// now "the staff note". The user-facing labels are "Staff note" and "Public
    /// note" regardless; a wire key is not a label.
    pub notes: Option<Note>,
    /// The per-station PUBLIC note, set via an edit; `None` at add and for every
    /// entry folded from a log written before the field existed. REPLACE
    /// semantics; derives NO correction, exactly like `notes`.
    ///
    /// Written FOR the observer and projected onto every roster surface,
    /// including the account-less one — so it is validated by the SAME shared
    /// `parse_note` guard (bounded, control- and bidi-rejecting) that the staff
    /// note uses. It is the first free-prose field this project renders on an
    /// unauthenticated page.
    pub public_note: Option<Note>,
    /// This round's outcome: `None` until net control calls the station in this
    /// round (a `round.started` resets it), then whatever the latest
    /// `station.outcome-set` said, absolutely. A
    /// `station.worked-set` that moves the cursor off this entry writes
    /// [`StationOutcome::Worked`]; moving the cursor ONTO it writes nothing.
    pub outcome: Option<StationOutcome>,
    /// Earlier rounds' outcomes as `(round, outcome)`, oldest first, holding only
    /// rounds in which the entry had one. Written only by `round.started`, which
    /// moves [`Self::outcome`] here tagged with the round that ended.
    pub outcome_history: Vec<(u32, StationOutcome)>,
    /// The fold-derived optimistic-concurrency version: `1` at
    /// `checkin.added`, `+1` on each applied `checkin.updated` and each applied
    /// `checkin.enriched`. The edit command compares its `expectedVersion`
    /// against this (compare-and-swap); there is NO physical `version` column.
    pub version: u64,
    /// WHICH way in this station arrived on — a connection in
    /// the session's frozen snapshot, named by its stable id, or the operator's
    /// own words for a way the owner never listed.
    ///
    /// `None` means *nobody recorded it* and is a FACT in its own right, never
    /// interchangeable with "arrived on the ADIF-export connection". The label a
    /// surface renders is a PROJECTION of this, resolved against the session's
    /// connection set through `crate::net::wire::resolve_via`; the id is the key
    /// and no stored record carries a label in its place.
    ///
    /// `None` for every entry folded from a log written before the field existed.
    pub via: Option<Via>,
    /// WHICH STATION passed this check-in's traffic, when one
    /// did. `None` means *not relayed*.
    ///
    /// **Deliberately NOT [`RosterEntry::via`], and the distinction is the whole
    /// reason this field exists.** `via` records how the traffic TRAVELLED — a
    /// connection of the session's snapshot, or the operator's words for one the
    /// owner never listed. This records WHO PASSED IT. They are different facts
    /// and one field cannot hold both without becoming ambiguous the first time
    /// they differ. An entry may carry both, one,
    /// or neither, and setting one never reads or writes the other.
    ///
    /// **Deliberately NOT [`crate::authz::Role`]`::Relay`, which shares the word
    /// and nothing else.** `Role::Relay` is an ACCOUNT permitted to log check-ins
    /// on this session — the lowest staff tier. This is a STATION that passed one
    /// check-in's traffic on the air. A **Logger** sitting beside net control may
    /// log a check-in that W1ABC relayed; an account holding **`Role::Relay`**
    /// may log a check-in nobody relayed.
    ///
    /// **Deliberately NOT [`RosterEntry::added_by`]**, which this field does not
    /// repeal: `added_by` answers which ACCOUNT typed the entry
    /// and stays the attribution every source badge reads. This answers which
    /// STATION passed the traffic, and it is a [`Callsign`] rather than an
    /// account id precisely because the ordinary on-air relaying station holds no
    /// NetRoll account at all. For an operator who holds `Role::Relay` and logs a
    /// station they themselves relayed the two carry the same callsign, and that
    /// coincidence is why the difference is stated here rather than inferred.
    ///
    /// `None` for every entry folded from a log written before the field existed.
    pub relayed_by: Option<Callsign>,
    /// The logging operator's callsign for a staff check-in, captured at add;
    /// `None` for a self check-in, a callsign-less logger, or an older add.
    /// Owner surfaces only, like [`RosterEntry::added_by`].
    pub added_by_callsign: Option<Callsign>,
    /// The derived per-field corrections, newest last. A pure
    /// fold projection, never carried in the event payload.
    pub corrections: Vec<Correction>,
}

impl RosterEntry {
    /// Whether this station was worked in any round; see [`worked_in_any_round`].
    pub fn worked(&self) -> bool {
        worked_in_any_round(self.outcome, &self.outcome_history)
    }
}

/// One applied `frequency.changed`, in the order the fold applied it.
///
/// [`SessionState::connection_frequencies`] answers "where is this connection
/// NOW"; a run of these answers "where was it AS AT a seq", which is what a
/// logged check-in needs, and which a last-write-wins map cannot say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrequencyMove {
    /// The `seq` of the `frequency.changed` event.
    pub seq: u64,
    /// The snapshot connection it moved.
    pub connection_id: Uuid,
    /// The frequency it moved that connection to, exact Hz.
    pub operating_frequency_hz: i64,
}

/// The last-write-wins frequency map from an ordered run of moves, cut off at
/// `seq` inclusive.
///
/// `moves` must arrive in non-decreasing `seq` order — the fold's own
/// precondition, which is why [`SessionState::frequency_moves`] is ordered by
/// construction and the adapter's lateral selects `ORDER BY seq`. The function
/// does not sort: sorting here would hide a caller that broke the precondition.
/// A debug build names that caller instead — `take_while` on a broken run would
/// otherwise return a plausible WRONG map with no signal at all.
pub fn frequencies_as_at(
    moves: impl IntoIterator<Item = FrequencyMove>,
    seq: u64,
) -> BTreeMap<Uuid, i64> {
    let mut previous_seq = 0u64;
    moves
        .into_iter()
        .inspect(|m| {
            debug_assert!(
                m.seq >= previous_seq,
                "frequencies_as_at: moves must arrive in non-decreasing seq order \
                 (saw seq {} after seq {previous_seq})",
                m.seq
            );
            previous_seq = m.seq;
        })
        .take_while(|m| m.seq <= seq)
        .map(|m| (m.connection_id, m.operating_frequency_hz))
        .collect()
}

/// The ONE overlay: `snapshot` with `frequencies` laid over each connection's
/// `planned_frequency_hz`, extracted into its own overlay because a moved
/// station keeps its planned frequency until it is explicitly changed.
///
/// A connection nobody moved keeps the frequency the snapshot recorded for it,
/// which is why an absent key leaves the value alone rather than clearing it.
/// `pub` because three consumers need it — [`SessionState::live_connections`],
/// [`SessionState::connections_at`] and the adapter's per-`seq` history read —
/// and a private second copy in `netroll-adapters` is exactly the drift that
/// once put a stale connection set into `list_active_now`.
pub fn overlay_frequencies(
    snapshot: &[NetConnectionWire],
    frequencies: &BTreeMap<Uuid, i64>,
) -> Vec<NetConnectionWire> {
    snapshot
        .iter()
        .map(|connection| match frequencies.get(&connection.id) {
            Some(hz) => NetConnectionWire {
                planned_frequency_hz: Some(*hz),
                ..connection.clone()
            },
            None => connection.clone(),
        })
        .collect()
}

/// The state projected from a session's ordered event log.
///
/// Every field is the fold's OUTPUT. `last_seq` is the highest `seq` the fold
/// has applied (0 = no events applied) — the snapshot cursor, a
/// value not a count. Scalars are last-write-wins in `seq` order; `roster`
/// preserves stable insertion (`seq`) order.
///
/// **`last_seq == 0` is overloaded**: it means both "no events applied yet"
/// and, indistinguishably, "the last applied event had `seq == 0`." This is
/// safe only because `seq` is contractually 1-indexed (see
/// [`crate::event::SessionEvent::seq`]) — the durable log must never
/// assign `seq = 0`. `fold`/`replay` do not and cannot detect a violation of
/// that contract; a `seq == 0` event is silently absorbed as a no-op.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionState {
    /// The projected lifecycle.
    pub lifecycle: SessionLifecycle,
    /// When the session started, epoch millis, once `session.started` folded.
    pub started_at: Option<u64>,
    /// When the session closed, epoch millis, once `session.closed` folded.
    pub closed_at: Option<u64>,
    /// The frequency each snapshot connection is operating on RIGHT NOW, keyed
    /// by the connection's id.
    ///
    /// Empty until a `frequency.changed` names one: a connection nobody moved
    /// is still on the frequency the session's frozen `definition_snapshot`
    /// recorded for it, so an absent key means "unchanged", never "zero". Only
    /// a renderer that holds the snapshot can overlay this, and every one of
    /// them does.
    ///
    /// A `BTreeMap` rather than a `HashMap` so a folded state is `Eq` and its
    /// iteration order is stable — `SessionState` is compared whole in tests
    /// and in the WS resume path.
    pub connection_frequencies: BTreeMap<Uuid, i64>,
    /// Every applied `frequency.changed`, in `seq` order by construction — the
    /// fold's non-decreasing-`seq` precondition is what orders it, so nothing
    /// sorts it and nothing may.
    ///
    /// Kept BESIDE the last-write-wins map above rather than replacing it: a
    /// live surface wants "now" and reads the map; a historical surface wants
    /// "as at the seq this station checked in", and folds this run
    /// through [`Self::connections_at`]. A map of "now" cannot answer the
    /// second question, and the two are tied together by a test so they cannot
    /// drift.
    pub frequency_moves: Vec<FrequencyMove>,
    /// The definition this session was spawned from (provenance).
    pub definition_id: Option<Uuid>,
    /// The definition version snapshotted at start (provenance).
    pub definition_version: Option<i32>,
    /// The BASE order: check-in order as changed by recorded `roster.reordered`
    /// and `roster.arranged` permutations. Readers that show the roster go
    /// through [`roster_view`].
    pub roster: Vec<RosterEntry>,
    /// Whether net control chose the base order: set by `roster.arranged`
    /// alone, `true` from an arrangement and `false` from a precedence reorder.
    /// A `roster.reordered`, a check-in or a removal leaves it, so a newcomer
    /// joins an arranged roster at the end without undoing the arrangement.
    pub arranged: bool,
    /// The order seq: the `seq` of the last `checkin.added`, `checkin.removed`,
    /// `roster.arranged` or `roster.reordered` that changed the base order's
    /// membership or order, 0 before any. The arrangement command's stale check
    /// compares a caller's expected value against it. A skipped add or a removal
    /// of an absent id changed nothing, so it moves nothing here either; a
    /// permutation always counts, identical order included, because someone
    /// acted.
    pub order_seq: u64,
    /// The single working-station cursor: the `check_in_id` of
    /// the station currently being worked, or `None` when none is. Because it is
    /// ONE optional value, "at most one station worked at a time" is
    /// a structural invariant — the fold cannot represent two. Moved by
    /// `station.worked-set` and `cursor.moved`; cleared when the working entry is
    /// removed, a round starts (`round.started`), or the session closes.
    pub working_check_in_id: Option<Uuid>,
    /// The net-level note, set by `session.note-set` (REPLACE,
    /// last-write-wins). Operator-only — never crosses the public wire.
    pub net_note: Option<Note>,
    /// The standing roster ordering mode, set by
    /// `roster.order-mode-set` (REPLACE, last-write-wins). INERT here: nothing in
    /// [`fold`] reads it, so replay order is unaffected by its value.
    /// [`roster_view`] reads it.
    pub roster_order_mode: RosterOrderMode,
    /// The single server-authoritative active NCS. Set to the
    /// starter at `session.started` (the starter is always a definition owner),
    /// moved by `control.handed-off`. `None` on a session that never started, or
    /// an older session with no recoverable starter (treated as "no active
    /// NCS" — the safe/inert reading for the presence sweep). Operator id —
    /// redacted from the public summary.
    pub active_ncs_account_id: Option<Uuid>,
    /// Net control's callsign as stored on the start or hand-off that put them
    /// in control; it survives the close, a rename and the account's deletion.
    /// `None` when none was stored. Owner surfaces only.
    pub active_ncs_callsign: Option<Callsign>,
    /// The projected control status: `Active` (default) or
    /// `Stalled`. Orthogonal to `lifecycle`. Public radio data — a paused net is
    /// visibly frozen, so this DOES cross the public wire (unlike
    /// `active_ncs_account_id`).
    pub control_state: ControlState,
    /// When the session stalled, epoch millis (the `ncs.stalled` event's `at`),
    /// or `None` while `Active`. The auto-close clock reads this:
    /// the presence sweep auto-closes at `stalled_at + AUTO_CLOSE_MILLIS`.
    pub stalled_at: Option<u64>,
    /// The accounts the NCS blocked from re-checking-in for the rest of THIS
    /// session — a deduped set folded from `station.blocked`
    /// events. The self-check-in path refuses an acting account present here.
    /// Session-scoped and ephemeral: it is derived solely from this session's own
    /// log, so a fresh session for the same net definition starts empty. Keyed on
    /// the account id, never the callsign. Operator/participant ids — redacted
    /// from the public projection.
    pub blocked_account_ids: Vec<Uuid>,
    /// How many explicit rounds have started (`round.started` events applied).
    /// Read the current round through [`Self::current_round`], never by adding
    /// to this.
    pub rounds_started: u32,
    /// The roll seq: the `seq` of the last APPLIED `station.worked-set`,
    /// `station.outcome-set`, `cursor.moved` or `round.started`, 0 before any.
    /// The roll-call commands' stale check compares a caller's expected value
    /// against it. An event its arm ignores (an off-roster target, an
    /// out-of-order round) changed nothing, so it moves nothing here either.
    pub roll_seq: u64,
    /// The highest `seq` applied — the snapshot cursor.
    pub last_seq: u64,
}

impl SessionState {
    /// The round the roll call is in: 1 before any `round.started`, then one
    /// more per applied start. The ONLY statement of that arithmetic.
    pub fn current_round(&self) -> u32 {
        self.rounds_started + 1
    }

    /// The session's connection set as it stands RIGHT NOW: the frozen
    /// `snapshot` overlaid with every `frequency.changed` this fold has seen.
    ///
    /// The stored snapshot is never rewritten — the moves live in the
    /// event log, exactly as the retired session-level frequency's did — so
    /// every surface that serves a session's connections has to apply them on
    /// the way out. This is the ONE place a LIVE set is made: the session
    /// summary, the public session view, the close webhook's top-level
    /// `connections` array, the summary email's `Reachable on:` lines AND the
    /// public discovery card all call it, so a QSY'd net cannot read one
    /// frequency on its own page and another on the card that links to it (the
    /// drift that made this a method rather than a per-crate `.map`).
    ///
    /// **Not for the exports, and not for a per-station label.**
    /// Those answer "what was this station worked on", which is a fact about a
    /// moment, not about now; they take the frozen snapshot and call
    /// [`Self::connections_at`] with each entry's `added_seq` instead. Handing
    /// this set to a per-station resolver was a real defect this shape now
    /// prevents.
    ///
    /// A connection nobody moved keeps the frequency the snapshot recorded for
    /// it — see [`overlay_frequencies`] and [`Self::connection_frequencies`].
    pub fn live_connections(&self, snapshot: &[NetConnectionWire]) -> Vec<NetConnectionWire> {
        overlay_frequencies(snapshot, &self.connection_frequencies)
    }

    /// The session's connection set as it stood when the fold applied `seq`:
    /// the frozen `snapshot` overlaid with every
    /// `frequency.changed` whose `seq <= seq`, last write wins.
    ///
    /// Called with a [`RosterEntry::added_seq`], it answers the frequency that
    /// station was worked on. A move AFTER the check-in is excluded — that is
    /// the defect; a move BEFORE it, even before any check-in, is included; no
    /// move at all yields the snapshot's planned value, which is why every
    /// never-moving fixture is green under this AND under the two wrong
    /// implementations. At `last_seq` it equals [`Self::live_connections`],
    /// and a test pins that so the two cannot drift.
    pub fn connections_at(
        &self,
        seq: u64,
        snapshot: &[NetConnectionWire],
    ) -> Vec<NetConnectionWire> {
        overlay_frequencies(
            snapshot,
            &frequencies_as_at(self.frequency_moves.iter().copied(), seq),
        )
    }
}

/// Projects a single event onto the state, returning the new state.
///
/// Total and panic-free (never returns an error, never rejects an ordering).
/// Events whose `seq` does not advance `last_seq` (`seq <= last_seq`) are
/// no-ops — the general idempotency guard. On an applied event: scalars are
/// last-write-wins; a `checkin.added` appends a roster entry only if its
/// `check_in_id` is not already present; `last_seq` is set to the event's
/// `seq`.
///
/// **Precondition: `events` (across successive `fold` calls) must be applied
/// in non-decreasing `seq` order.** The guard is a plain numeric comparison
/// against `last_seq`, not a set/log-membership check — it cannot tell "a
/// `seq` I've already applied" apart from "a `seq` that arrives out of order
/// after a higher one." Folding a lower `seq` after a higher one has already
/// been applied silently discards that lower-`seq` event as if it were a
/// duplicate, even though it was never actually folded. Supplying an ordered
/// slice is [`replay`]'s and its caller's responsibility (the adapter's query is
/// expected to `ORDER BY seq`); `fold` itself does not sort or validate.
pub fn fold(mut state: SessionState, event: &SessionEvent) -> SessionState {
    // Monotonic idempotency guard: a non-advancing seq is inert for every kind.
    if event.seq <= state.last_seq {
        return state;
    }
    match &event.body {
        SessionEventBody::SessionStarted {
            definition_id,
            definition_version,
            ncs_callsign,
        } => {
            apply_session_started(
                &mut state,
                event,
                *definition_id,
                *definition_version,
                ncs_callsign,
            );
        }
        SessionEventBody::FrequencyChanged {
            connection_id,
            operating_frequency_hz,
        } => {
            apply_frequency_changed(&mut state, event, *connection_id, *operating_frequency_hz);
        }
        // EXHAUSTIVE `_`-bound destructure, no `..` rest pattern: a new field on
        // `checkin.added` must fail to compile HERE until someone decides
        // whether the fold projects it onto `RosterEntry`, rather than being
        // silently dropped. That compile error is the guard working.
        //
        // `client_event_id` is the only field NOT projected, and deliberately:
        // it is the CALLER's idempotency token, consumed by the write path's
        // dedupe before the fold ever sees it, and it is not a fact about the
        // station.
        SessionEventBody::CheckinAdded {
            check_in_id,
            callsign,
            signal_report,
            staying,
            name,
            location,
            grid,
            source,
            via,
            relayed_by,
            added_by_callsign,
            client_event_id: _,
        } => {
            apply_checkin_added(
                &mut state,
                event,
                &AddedCheckIn {
                    check_in_id: *check_in_id,
                    callsign,
                    signal_report,
                    staying: *staying,
                    name,
                    location,
                    grid,
                    source: *source,
                    via,
                    relayed_by,
                    added_by_callsign,
                },
            );
        }
        SessionEventBody::CheckinUpdated {
            check_in_id,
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
        } => {
            apply_checkin_updated(
                &mut state,
                event,
                &EditedCheckIn {
                    check_in_id: *check_in_id,
                    callsign,
                    name,
                    location,
                    grid,
                    signal_report,
                    staying: *staying,
                    precedence: *precedence,
                    traffic: *traffic,
                    notes,
                    public_note,
                    via,
                    relayed_by,
                },
            );
        }
        SessionEventBody::CheckinRemoved { check_in_id } => {
            apply_checkin_removed(&mut state, event, *check_in_id);
        }
        SessionEventBody::CheckinEnriched {
            check_in_id,
            name,
            location,
            grid,
            // Provenance for the log and the owner wire; the roster keeps no
            // per-field source, so the fold has nothing to do with it.
            source: _,
        } => {
            apply_checkin_enriched(&mut state, *check_in_id, name, location, grid);
        }
        SessionEventBody::RosterReordered { order } => {
            apply_roster_reordered(&mut state, event, order);
        }
        SessionEventBody::RosterArranged { order, arranged } => {
            apply_roster_arranged(&mut state, event, order, *arranged);
        }
        SessionEventBody::StationWorkedSet { check_in_id } => {
            apply_station_worked_set(&mut state, event, *check_in_id);
        }
        SessionEventBody::StationOutcomeSet {
            check_in_id,
            outcome,
        } => {
            apply_station_outcome_set(&mut state, event, *check_in_id, *outcome);
        }
        SessionEventBody::CursorMoved { check_in_id } => {
            apply_cursor_moved(&mut state, event, *check_in_id);
        }
        SessionEventBody::RoundStarted { round } => {
            apply_round_started(&mut state, event, *round);
        }
        SessionEventBody::SessionNoteSet { note } => {
            apply_session_note_set(&mut state, note);
        }
        SessionEventBody::RosterOrderModeSet { mode } => {
            apply_roster_order_mode_set(&mut state, *mode);
        }
        SessionEventBody::SessionClosed => {
            apply_session_closed(&mut state, event);
        }
        SessionEventBody::NcsStalled => {
            apply_ncs_stalled(&mut state, event);
        }
        SessionEventBody::NcsResumed => {
            apply_ncs_resumed(&mut state);
        }
        SessionEventBody::ControlHandedOff {
            new_ncs_account_id,
            new_ncs_callsign,
        } => {
            apply_control_handed_off(&mut state, *new_ncs_account_id, new_ncs_callsign);
        }
        SessionEventBody::StationBlocked { account_id } => {
            apply_station_blocked(&mut state, *account_id);
        }
    }
    state.last_seq = event.seq;
    state
}

fn apply_session_started(
    state: &mut SessionState,
    event: &SessionEvent,
    definition_id: Uuid,
    definition_version: i32,
    ncs_callsign: &Option<Callsign>,
) {
    state.lifecycle = SessionLifecycle::Live;
    state.started_at = Some(event.at);
    state.definition_id = Some(definition_id);
    state.definition_version = Some(definition_version);
    // The starter (always a definition owner) is the
    // initial active NCS. Reading the envelope's actor_id here is
    // additive — the payload is unchanged. control_state defaults Active.
    state.active_ncs_account_id = event.actor_id;
    // Stored at start; an older start has none and names nobody.
    state.active_ncs_callsign = ncs_callsign.clone();
    state.control_state = ControlState::Active;
    state.stalled_at = None;
}

fn apply_frequency_changed(
    state: &mut SessionState,
    event: &SessionEvent,
    connection_id: Uuid,
    operating_frequency_hz: i64,
) {
    state
        .connection_frequencies
        .insert(connection_id, operating_frequency_hz);
    // The same move, kept in order, so a historical surface
    // can ask where this connection was AS AT a check-in's seq. Pushed
    // after `fold`'s idempotency guard, so the run is strictly
    // increasing in seq by construction.
    state.frequency_moves.push(FrequencyMove {
        seq: event.seq,
        connection_id,
        operating_frequency_hz,
    });
}

// What a `checkin.added` puts on the roster, by name: the relaying station and the logger have one
// type, so as positional arguments they could trade places unseen.
struct AddedCheckIn<'a> {
    check_in_id: Uuid,
    callsign: &'a Callsign,
    signal_report: &'a Option<SignalReport>,
    staying: StayingStatus,
    name: &'a Option<Name>,
    location: &'a Option<Location>,
    grid: &'a Option<Grid>,
    source: CheckInSource,
    via: &'a Option<Via>,
    relayed_by: &'a Option<Callsign>,
    added_by_callsign: &'a Option<Callsign>,
}

fn apply_checkin_added(state: &mut SessionState, event: &SessionEvent, added: &AddedCheckIn<'_>) {
    // Entity-level dedupe: skip the add if this check_in_id is already
    // on the roster, even at a distinct advancing seq.
    let already_present = state
        .roster
        .iter()
        .any(|entry| entry.check_in_id == added.check_in_id);
    if !already_present {
        state.roster.push(RosterEntry {
            check_in_id: added.check_in_id,
            callsign: added.callsign.clone(),
            added_at: event.at,
            added_by: event.actor_id,
            // The third envelope fact — WHEN in the log this
            // station arrived, so its frequency can be read as at that
            // moment rather than as at close.
            added_seq: event.seq,
            // The staff/self provenance set at the write
            // path; a historical field-less add carries Staff by default.
            source: added.source,
            signal_report: added.signal_report.clone(),
            staying: added.staying,
            // Name/location are captured at add time from the per-net
            // roster memory prefill; a field-less/historical
            // add folds them to None. Earlier they were set only
            // via an edit.
            name: added.name.clone(),
            location: added.location.clone(),
            // The grid a self check-in carries from the profile, or a
            // staff add's body; the bar sends none, and a late callbook
            // answer fills it through `checkin.enriched`. An older add
            // folds it to None.
            grid: added.grid.clone(),
            // Precedence/traffic are edit-only: the
            // conservative Routine default, no declared traffic, at add.
            precedence: Precedence::default(),
            traffic: None,
            // Both notes are edit-only, and a fresh check-in has not
            // been called in any round.
            notes: None,
            public_note: None,
            outcome: None,
            outcome_history: Vec::new(),
            // The way in, captured AT ADD — unlike the
            // edit-only fields above. An older add folds to None,
            // which means "nobody recorded it" and not "the export
            // connection".
            via: added.via.clone(),
            // WHO passed the traffic, captured AT ADD beside
            // the way in — a different fact from it, never a substitute
            // for it. An older add folds to None, which means "not
            // relayed".
            relayed_by: added.relayed_by.clone(),
            added_by_callsign: added.added_by_callsign.clone(),
            // The CAS version starts at 1; each applied edit or late
            // callbook fill bumps it.
            version: 1,
            corrections: Vec::new(),
        });
        state.order_seq = event.seq;
    }
}

// The full post-edit field set of a `checkin.updated`, by name: its two notes have one type, so as
// positional arguments they could trade places unseen.
struct EditedCheckIn<'a> {
    check_in_id: Uuid,
    callsign: &'a Callsign,
    name: &'a Option<Name>,
    location: &'a Option<Location>,
    grid: &'a Option<Grid>,
    signal_report: &'a Option<SignalReport>,
    staying: StayingStatus,
    precedence: Precedence,
    traffic: Option<TrafficCount>,
    notes: &'a Option<Note>,
    public_note: &'a Option<Note>,
    via: &'a Option<Via>,
    relayed_by: &'a Option<Callsign>,
}

fn apply_checkin_updated(state: &mut SessionState, event: &SessionEvent, edit: &EditedCheckIn<'_>) {
    // Find the roster entry by its stable id; a no-op when absent,
    // because the fold is total and panic-free on an unknown id.
    if let Some(entry) = state
        .roster
        .iter_mut()
        .find(|entry| entry.check_in_id == edit.check_in_id)
    {
        derive_corrections(entry, edit, event);
        replace_editable_fields(entry, edit);
        entry.version += 1;
    }
}

fn derive_corrections(entry: &mut RosterEntry, edit: &EditedCheckIn<'_>, event: &SessionEvent) {
    let at = event.at;
    // Derive a Correction for each editable field whose value CHANGED.
    // The audit annotation reconstructs identically on replay.
    if entry.callsign != *edit.callsign {
        entry.corrections.push(Correction {
            field: CorrectionField::Callsign,
            from: Some(CorrectionValue::Text(entry.callsign.as_str().to_owned())),
            to: Some(CorrectionValue::Text(edit.callsign.as_str().to_owned())),
            at,
        });
    }
    if entry.name != *edit.name {
        entry.corrections.push(Correction {
            field: CorrectionField::Name,
            from: entry
                .name
                .as_ref()
                .map(|n| CorrectionValue::Text(n.as_str().to_owned())),
            to: edit
                .name
                .as_ref()
                .map(|n| CorrectionValue::Text(n.as_str().to_owned())),
            at,
        });
    }
    if entry.location != *edit.location {
        entry.corrections.push(Correction {
            field: CorrectionField::Location,
            from: entry
                .location
                .as_ref()
                .map(|l| CorrectionValue::Text(l.as_str().to_owned())),
            to: edit
                .location
                .as_ref()
                .map(|l| CorrectionValue::Text(l.as_str().to_owned())),
            at,
        });
    }
    // The grid annotates BETWEEN location and
    // signal-report, holding the documented callsign→name→location→
    // grid→signal-report→staying→precedence→traffic→via→relaying
    // station order the TS reducer mirrors byte-for-byte. Comparing `Option<Grid>`
    // directly is what keeps a historical entry (None vs None) from
    // fabricating a correction for a field it never had.
    if entry.grid != *edit.grid {
        entry.corrections.push(Correction {
            field: CorrectionField::Grid,
            from: entry
                .grid
                .as_ref()
                .map(|g| CorrectionValue::Text(g.as_str().to_owned())),
            to: edit
                .grid
                .as_ref()
                .map(|g| CorrectionValue::Text(g.as_str().to_owned())),
            at,
        });
    }
    if entry.signal_report != *edit.signal_report {
        entry.corrections.push(Correction {
            field: CorrectionField::SignalReport,
            from: entry
                .signal_report
                .as_ref()
                .map(|r| CorrectionValue::Text(r.as_str().to_owned())),
            to: edit
                .signal_report
                .as_ref()
                .map(|r| CorrectionValue::Text(r.as_str().to_owned())),
            at,
        });
    }
    if entry.staying != edit.staying {
        entry.corrections.push(Correction {
            field: CorrectionField::Staying,
            from: Some(CorrectionValue::Text(entry.staying.as_str().to_owned())),
            to: Some(CorrectionValue::Text(edit.staying.as_str().to_owned())),
            at,
        });
    }
    // Precedence/traffic corrections are appended AFTER the
    // field checks above so the derived order stays deterministic and
    // the TS mirror matches byte-for-byte.
    if entry.precedence != edit.precedence {
        entry.corrections.push(Correction {
            field: CorrectionField::Precedence,
            from: Some(CorrectionValue::Text(entry.precedence.as_str().to_owned())),
            to: Some(CorrectionValue::Text(edit.precedence.as_str().to_owned())),
            at,
        });
    }
    if entry.traffic != edit.traffic {
        entry.corrections.push(Correction {
            field: CorrectionField::Traffic,
            from: entry
                .traffic
                .map(|t| CorrectionValue::Text(t.get().to_string())),
            to: edit
                .traffic
                .map(|t| CorrectionValue::Text(t.get().to_string())),
            at,
        });
    }
    // `via` annotates after the fields above, so the
    // derived order stays deterministic and the TS mirror matches
    // byte-for-byte. `from`/`to` carry the STRUCTURED value — the
    // fold cannot resolve a connection id to a label, and a
    // projection that could is the only place allowed to try.
    if entry.via != *edit.via {
        entry.corrections.push(Correction {
            field: CorrectionField::Via,
            from: entry.via.clone().map(CorrectionValue::Via),
            to: edit.via.clone().map(CorrectionValue::Via),
            at,
        });
    }
    // The relaying station annotates LAST, after `via`,
    // for the same determinism reason. It carries `Text` and NOT a
    // third `CorrectionValue` variant: a callsign is already the
    // text a reader reads, which is the whole reason `Via` needed a
    // variant of its own and this does not.
    if entry.relayed_by != *edit.relayed_by {
        entry.corrections.push(Correction {
            field: CorrectionField::RelayedBy,
            from: entry
                .relayed_by
                .as_ref()
                .map(|c| CorrectionValue::Text(c.as_str().to_owned())),
            to: edit
                .relayed_by
                .as_ref()
                .map(|c| CorrectionValue::Text(c.as_str().to_owned())),
            at,
        });
    }
}

fn replace_editable_fields(entry: &mut RosterEntry, edit: &EditedCheckIn<'_>) {
    // Last-write-wins REPLACE of the editable fields; the caller bumps the version.
    entry.callsign = edit.callsign.clone();
    entry.name = edit.name.clone();
    entry.location = edit.location.clone();
    entry.grid = edit.grid.clone();
    entry.signal_report = edit.signal_report.clone();
    entry.staying = edit.staying;
    entry.precedence = edit.precedence;
    entry.traffic = edit.traffic;
    // BOTH notes are REPLACED last-write-wins with NO correction
    // derived: a note is running
    // round commentary, not a corrected mis-entry, so neither a
    // `CorrectionField::Notes` nor a public-note member exists and
    // `derive_corrections` pushes no annotation. They are INDEPENDENT fields —
    // replacing one never moves the other.
    entry.notes = edit.notes.clone();
    entry.public_note = edit.public_note.clone();
    // REPLACE like every other member of the FULL
    // post-edit set — which is why a writer that fails to carry
    // `via` forward WIPES it rather than leaving it alone.
    entry.via = edit.via.clone();
    // REPLACE, exactly like `via` — so a writer that
    // fails to carry the relaying station forward ERASES it. That is
    // what the edit use case's exhaustive read of the stored entry prevents.
    entry.relayed_by = edit.relayed_by.clone();
}

fn apply_checkin_removed(state: &mut SessionState, event: &SessionEvent, check_in_id: Uuid) {
    // Tombstone: drop the row from the PROJECTED roster; the append-only
    // log retains the full history. A no-op on an absent id.
    let before = state.roster.len();
    state
        .roster
        .retain(|entry| entry.check_in_id != check_in_id);
    if state.roster.len() != before {
        state.order_seq = event.seq;
    }
    // A removed entry must not remain the phantom cursor target: clear
    // the cursor if it pointed at the removed row.
    if state.working_check_in_id == Some(check_in_id) {
        state.working_check_in_id = None;
    }
}

fn apply_checkin_enriched(
    state: &mut SessionState,
    check_in_id: Uuid,
    name: &Option<Name>,
    location: &Option<Location>,
    grid: &Option<Grid>,
) {
    // An absent id is a no-op, as for an update: the fold is total.
    if let Some(entry) = state
        .roster
        .iter_mut()
        .find(|entry| entry.check_in_id == check_in_id)
    {
        // Fill only what is still empty, so an edit that landed while
        // the lookup ran is never overwritten and replay matches live.
        if entry.name.is_none() {
            entry.name = name.clone();
        }
        if entry.location.is_none() {
            entry.location = location.clone();
        }
        if entry.grid.is_none() {
            entry.grid = grid.clone();
        }
        // Unconditional, even when nothing filled: a form seeded before
        // the fill must 409 rather than wipe it, and the write path
        // never appends a fill-less enrichment, so every client bumps
        // in step. No correction: a fill is not a corrected mis-entry.
        entry.version += 1;
    }
}

fn apply_roster_reordered(state: &mut SessionState, event: &SessionEvent, order: &[Uuid]) {
    // No version bump, no corrections — a reorder is not a per-entry
    // edit. The sort LOGIC lives at the command boundary
    // (`order_by_precedence`), never here. Old logs' worked-sink
    // permutations land here too, as base-order changes.
    state.roster = permuted(std::mem::take(&mut state.roster), order);
    state.order_seq = event.seq;
}

fn apply_roster_arranged(
    state: &mut SessionState,
    event: &SessionEvent,
    order: &[Uuid],
    arranged: bool,
) {
    state.roster = permuted(std::mem::take(&mut state.roster), order);
    state.arranged = arranged;
    state.order_seq = event.seq;
}

fn apply_station_worked_set(
    state: &mut SessionState,
    event: &SessionEvent,
    check_in_id: Option<Uuid>,
) {
    // Move the SINGLE working-cursor pointer. This
    // never reorders the roster, bumps a version, or derives corrections —
    // it is a pointer move, not a permutation or a per-entry edit. Under
    // worked-sink the station still sinks, but only in `roster_view`.
    match check_in_id {
        Some(id) => {
            // Only move to an id that is actually on the roster; an
            // off-roster/unknown id is a TOTAL no-op, as an edit of an
            // absent id is. The COMMAND boundary
            // rejects unknown ids — this is defense in depth.
            let on_roster = state.roster.iter().any(|e| e.check_in_id == id);
            if on_roster {
                // The legacy "set working" key: the cursor LEAVING a
                // DIFFERENT entry records it worked, overwriting a
                // no-answer, because that is what every stored log of
                // this kind meant. Re-setting the SAME id writes nothing
                // (it never left), and the entry moved onto keeps its
                // outcome.
                if let Some(prev) = state.working_check_in_id
                    && prev != id
                    && let Some(entry) = state.roster.iter_mut().find(|e| e.check_in_id == prev)
                {
                    entry.outcome = Some(StationOutcome::Worked);
                }
                state.working_check_in_id = Some(id);
                state.roll_seq = event.seq;
            }
        }
        None => {
            // Clear the cursor, recording the completed station worked.
            // Unlike `cursor.moved {null}` and `session.closed`, which
            // mark nothing: old logs depend on this toggle-off marking.
            if let Some(prev) = state.working_check_in_id
                && let Some(entry) = state.roster.iter_mut().find(|e| e.check_in_id == prev)
            {
                entry.outcome = Some(StationOutcome::Worked);
            }
            state.working_check_in_id = None;
            state.roll_seq = event.seq;
        }
    }
}

fn apply_station_outcome_set(
    state: &mut SessionState,
    event: &SessionEvent,
    check_in_id: Uuid,
    outcome: Option<StationOutcome>,
) {
    // ABSOLUTE, never counted: the command computes `attempts`, so a
    // replay and an undo both land on exactly the value recorded. An
    // off-roster id finds no entry and changes nothing.
    if let Some(entry) = state
        .roster
        .iter_mut()
        .find(|e| e.check_in_id == check_in_id)
    {
        entry.outcome = outcome;
        state.roll_seq = event.seq;
    }
}

fn apply_cursor_moved(state: &mut SessionState, event: &SessionEvent, check_in_id: Option<Uuid>) {
    // A pointer move that marks NOTHING, which is the whole difference
    // from `station.worked-set`. An off-roster target is ignored, the
    // tolerance `apply_station_worked_set` shows; a clear always applies.
    match check_in_id {
        Some(id) if !state.roster.iter().any(|e| e.check_in_id == id) => {}
        target => {
            state.working_check_in_id = target;
            state.roll_seq = event.seq;
        }
    }
}

fn apply_round_started(state: &mut SessionState, event: &SessionEvent, round: u32) {
    // Checked, because the fold is panic-free and a debug build panics on
    // `u32` overflow: a stored `u32::MAX` must fold (applied or ignored),
    // not crash. Once this holds, neither the increment nor
    // `current_round` can overflow, because an applied `round` fits.
    if state.current_round().checked_add(1) == Some(round) {
        let ended = state.current_round();
        for entry in &mut state.roster {
            if let Some(outcome) = entry.outcome.take() {
                entry.outcome_history.push((ended, outcome));
            }
        }
        state.working_check_in_id = None;
        state.rounds_started += 1;
        state.roll_seq = event.seq;
    }
}

fn apply_session_note_set(state: &mut SessionState, note: &Option<Note>) {
    // REPLACE the net-level note last-write-wins; `None`
    // clears it. No version bump, no corrections (session-scoped).
    state.net_note = note.clone();
}

fn apply_roster_order_mode_set(state: &mut SessionState, mode: RosterOrderMode) {
    // REPLACE the ordering mode last-write-wins, mirroring
    // the net note. Deliberately nothing more: the fold records the
    // intent and never acts on it; `roster_view` does.
    state.roster_order_mode = mode;
}

fn apply_session_closed(state: &mut SessionState, event: &SessionEvent) {
    state.lifecycle = SessionLifecycle::Closed;
    state.closed_at = Some(event.at);
    // A closed session accepts no further `station.worked-set`
    // events (review finding): clear a lingering cursor
    // the same way `CheckinRemoved` does, so "currently working"
    // never renders as a permanent artifact on a closed roster.
    state.working_check_in_id = None;
    // A closed net is neither active nor stalled: reset
    // the control axis to its inert defaults so a closed session never
    // renders net-paused.
    state.control_state = ControlState::Active;
    state.stalled_at = None;
}

fn apply_ncs_stalled(state: &mut SessionState, event: &SessionEvent) {
    // The active NCS's presence dropped. Move the
    // control axis to Stalled and stamp the stall instant (the auto-close
    // clock). The lifecycle is UNTOUCHED — a stalled session is still Live.
    state.control_state = ControlState::Stalled;
    state.stalled_at = Some(event.at);
}

fn apply_ncs_resumed(state: &mut SessionState) {
    // The active NCS returned before auto-close. Back
    // to Active under the SAME active NCS; clear the stall instant.
    state.control_state = ControlState::Active;
    state.stalled_at = None;
}

fn apply_control_handed_off(
    state: &mut SessionState,
    new_ncs_account_id: Uuid,
    new_ncs_callsign: &Option<Callsign>,
) {
    // A handoff or claim moves the active NCS and
    // always brings the net back to Active under the new controller.
    state.active_ncs_account_id = Some(new_ncs_account_id);
    // Never the previous NCS's: a hand-off that stored none names nobody.
    state.active_ncs_callsign = new_ncs_callsign.clone();
    state.control_state = ControlState::Active;
    state.stalled_at = None;
}

fn apply_station_blocked(state: &mut SessionState, account_id: Uuid) {
    // Append the account to the session's blocklist,
    // deduped (append-if-absent) so re-blocking the same account keeps a
    // single entry. Session-scoped and ephemeral — derived solely from this
    // session's own log. No version bump, no corrections.
    if !state.blocked_account_ids.contains(&account_id) {
        state.blocked_account_ids.push(account_id);
    }
}

/// Reconstructs session state by folding the events with `seq > since`.
///
/// `replay(log, 0)` is the full reconstruction from empty. `replay(log, since)`
/// is the delta a resuming client applies over its known state;
/// because [`fold`]'s guard makes non-advancing events inert, applying the tail
/// on top of state@since reproduces the authoritative state@latest — provided
/// the tail is drawn from the SAME session's log as the baseline state (the
/// guard has no way to detect a baseline/tail mismatch; scoping to one
/// session's log is the adapter's job, per [`SessionEvent`]'s doc).
///
/// **`events` must already be in non-decreasing `seq` order** — see [`fold`]'s
/// precondition note; `replay` filters and folds the slice as given, it does
/// not sort it.
pub fn replay(events: &[SessionEvent], since: u64) -> SessionState {
    events
        .iter()
        .filter(|event| event.seq > since)
        .fold(SessionState::default(), fold)
}

// The ONE permutation both order events apply, so a `roster.arranged` and a
// `roster.reordered` naming the same ids can never fold differently. Total:
// unknown ids are ignored and unnamed entries follow in their prior order.
fn permuted(mut remaining: Vec<RosterEntry>, order: &[Uuid]) -> Vec<RosterEntry> {
    let mut reordered = Vec::with_capacity(remaining.len());
    for id in order {
        if let Some(pos) = remaining.iter().position(|entry| entry.check_in_id == *id) {
            reordered.push(remaining.remove(pos));
        }
    }
    reordered.append(&mut remaining);
    reordered
}

/// Computes the precedence order for a roster: a PURE, STABLE sort by
/// [`Precedence::sort_rank`] — Emergency → Priority → Routine, preserving each
/// entry's relative order in the given base within a tier (so an arranged
/// roster keeps its arrangement inside each tier). Returns the `check_in_id`s in
/// the resulting order — the `order` the precedence command records as
/// `roster.arranged {arranged: false}`. No I/O; the fold applies the returned
/// permutation as a dumb projection (the sort logic is here, at the command
/// boundary, NOT in `fold`).
pub fn order_by_precedence(roster: &[RosterEntry]) -> Vec<Uuid> {
    let mut ordered: Vec<&RosterEntry> = roster.iter().collect();
    // `sort_by_key` is a STABLE sort, so entries sharing a rank keep their prior
    // relative order (the intra-tier tie-break).
    ordered.sort_by_key(|entry| entry.precedence.sort_rank());
    ordered.iter().map(|entry| entry.check_in_id).collect()
}

/// Stable-partitions a display `order` so stations worked THIS round sink below
/// the rest: an entry sinks when its current-round `outcome` is
/// [`StationOutcome::Worked`]. Each group keeps the relative order it was handed.
/// A no-answer, or a station worked only in an earlier round, is still waiting.
///
/// `working` is the session's working-cursor id. The entry holding it is EXEMPT
/// and stays with the waiting group, because moving the cursor onto a station
/// never touches its outcome: a station re-worked by `station.worked-set` still
/// carries the `Worked` it got when the cursor last left it. Without the
/// exemption the station the NCS is working right now would sit in the collapsed
/// worked block. It is an ordering rule rather than a fold-side reset of the
/// outcome, because clearing an outcome on a cursor move would change what
/// replay means for every historical log. Every worked-sink permutation an old
/// log recorded was computed with this exemption.
///
/// Total: the result is a permutation of `order` (same length, same set). An id
/// in `order` that is not on `roster` is treated as waiting, matching the fold's
/// own tolerance for ids it does not recognize.
pub fn partition_worked_last(
    roster: &[RosterEntry],
    working: Option<Uuid>,
    order: &[Uuid],
) -> Vec<Uuid> {
    let (worked, unworked): (Vec<Uuid>, Vec<Uuid>) = order.iter().partition(|id| {
        working != Some(**id)
            && roster
                .iter()
                .find(|entry| entry.check_in_id == **id)
                .is_some_and(|entry| entry.outcome == Some(StationOutcome::Worked))
    });
    // `Iterator::partition` preserves the input order within each output, which
    // IS the stability the "precedence inner" ordering rests on.
    unworked.into_iter().chain(worked).collect()
}

/// The roster in the order a reader shows it: under
/// [`RosterOrderMode::WorkedSink`] on a `Live` session,
/// [`partition_worked_last`] over the base order; otherwise the base order.
///
/// Only while live, so a closed session's exports and pages read the base
/// order, and an old log closed with the cursor on a worked station (close
/// clears the cursor, which would lift its exemption) keeps the order it
/// recorded.
pub fn roster_view(state: &SessionState) -> Vec<&RosterEntry> {
    if state.roster_order_mode != RosterOrderMode::WorkedSink
        || state.lifecycle != SessionLifecycle::Live
    {
        return state.roster.iter().collect();
    }
    let base: Vec<Uuid> = state.roster.iter().map(|e| e.check_in_id).collect();
    partition_worked_last(&state.roster, state.working_check_in_id, &base)
        .iter()
        .filter_map(|id| state.roster.iter().find(|e| e.check_in_id == *id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check_in::EnrichmentSource;

    /// Reads the TEXT side of a correction value, for the eight fields whose
    /// display form the fold can compute. A `via` correction carries
    /// [`CorrectionValue::Via`] instead and is asserted structurally.
    fn text_of(value: Option<&CorrectionValue>) -> Option<&str> {
        match value? {
            CorrectionValue::Text(text) => Some(text.as_str()),
            CorrectionValue::Via(_) => None,
        }
    }

    fn callsign(s: &str) -> Callsign {
        crate::callsign::parse_callsign(s).expect("valid test callsign")
    }

    fn started(seq: u64, at: u64) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(100)),
            at,
            body: SessionEventBody::SessionStarted {
                ncs_callsign: None,
                definition_id: Uuid::from_u128(7),
                definition_version: 3,
            },
        }
    }

    /// The snapshot connection the frequency fixtures move.
    fn connection(n: u128) -> Uuid {
        Uuid::from_u128(0xC0FFEE << 32 | n)
    }

    fn freq(seq: u64, at: u64, connection_n: u128, hz: i64) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: None,
            at,
            body: SessionEventBody::FrequencyChanged {
                connection_id: connection(connection_n),
                operating_frequency_hz: hz,
            },
        }
    }

    fn checkin(seq: u64, at: u64, id: u128, call: &str) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(200)),
            at,
            body: SessionEventBody::CheckinAdded {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                client_event_id: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                name: None,
                location: None,
                grid: None,
                source: CheckInSource::Staff,
                via: None,
                relayed_by: None,
                added_by_callsign: None,
            },
        }
    }

    /// A self-sourced `checkin.added` — the participant checked
    /// themselves in, so `source` is `SelfService` and `actor_id` is the
    /// participant's own account (the ownership handle `owns_check_in` reads).
    fn checkin_self(seq: u64, at: u64, id: u128, call: &str) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(200)),
            at,
            body: SessionEventBody::CheckinAdded {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                client_event_id: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                name: None,
                location: None,
                grid: None,
                source: CheckInSource::SelfService,
                via: None,
                relayed_by: None,
                added_by_callsign: None,
            },
        }
    }

    /// A `checkin.added` carrying a prefilled name/location — the
    /// identity-only fields the roster memory remembers, projected onto the
    /// roster entry at add time.
    fn checkin_named(
        seq: u64,
        at: u64,
        id: u128,
        call: &str,
        name: Option<&str>,
        location: Option<&str>,
    ) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(200)),
            at,
            body: SessionEventBody::CheckinAdded {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                client_event_id: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                name: name.map(|n| {
                    crate::check_in::parse_name(n)
                        .expect("valid")
                        .expect("non-blank")
                }),
                location: location.map(|l| {
                    crate::check_in::parse_location(l)
                        .expect("valid")
                        .expect("non-blank")
                }),
                grid: None,
                source: CheckInSource::Staff,
                via: None,
                relayed_by: None,
                added_by_callsign: None,
            },
        }
    }

    /// A `checkin.added` carrying a free-text location AND a Maidenhead grid
    /// — the two are independent fields, so the helper takes both.
    fn checkin_located(
        seq: u64,
        at: u64,
        id: u128,
        call: &str,
        location: Option<&str>,
        grid: Option<&str>,
    ) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(200)),
            at,
            body: SessionEventBody::CheckinAdded {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                client_event_id: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                name: None,
                location: location.map(|l| {
                    crate::check_in::parse_location(l)
                        .expect("valid")
                        .expect("non-blank")
                }),
                grid: grid.map(|g| crate::profile::parse_grid(g).expect("valid grid")),
                source: CheckInSource::Staff,
                via: None,
                relayed_by: None,
                added_by_callsign: None,
            },
        }
    }

    /// A `checkin.updated` that carries a location, a grid and a report, keeping
    /// the other editable fields at their unchanged baselines so a test can pin
    /// exactly which corrections derive and in what order.
    fn updated_grid(
        seq: u64,
        at: u64,
        id: u128,
        call: &str,
        location: Option<&str>,
        grid: Option<&str>,
        signal_report: Option<&str>,
    ) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::CheckinUpdated {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                name: None,
                location: location.map(|l| {
                    crate::check_in::parse_location(l)
                        .expect("valid")
                        .expect("non-blank")
                }),
                grid: grid.map(|g| crate::profile::parse_grid(g).expect("valid grid")),
                signal_report: signal_report.map(report),
                staying: StayingStatus::InAndOut,
                precedence: Precedence::Routine,
                traffic: None,
                notes: None,
                public_note: None,
                via: None,
                relayed_by: None,
            },
        }
    }

    fn closed(seq: u64, at: u64) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(100)),
            at,
            body: SessionEventBody::SessionClosed,
        }
    }

    fn report(s: &str) -> SignalReport {
        crate::check_in::parse_signal_report(s)
            .expect("valid")
            .expect("non-blank")
    }

    #[allow(clippy::too_many_arguments)]
    fn updated(
        seq: u64,
        at: u64,
        id: u128,
        call: &str,
        name: Option<&str>,
        location: Option<&str>,
        signal_report: Option<&str>,
        staying: StayingStatus,
    ) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::CheckinUpdated {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                name: name.map(|n| {
                    crate::check_in::parse_name(n)
                        .expect("valid")
                        .expect("non-blank")
                }),
                location: location.map(|l| {
                    crate::check_in::parse_location(l)
                        .expect("valid")
                        .expect("non-blank")
                }),
                grid: None,
                signal_report: signal_report.map(report),
                staying,
                // Precedence/traffic default to the conservative baseline; the
                // dedicated `updated_precedence` helper exercises non-defaults.
                precedence: Precedence::Routine,
                traffic: None,
                // Notes default to None; the dedicated `updated_notes` helper
                // exercises the per-station note edit path.
                notes: None,
                public_note: None,
                via: None,
                relayed_by: None,
            },
        }
    }

    /// A `checkin.updated` that carries a specific precedence + traffic count,
    /// keeping the other editable fields at their current-unchanged values.
    #[allow(clippy::too_many_arguments)]
    fn updated_precedence(
        seq: u64,
        at: u64,
        id: u128,
        call: &str,
        precedence: Precedence,
        traffic: Option<i64>,
    ) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::CheckinUpdated {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                name: None,
                location: None,
                grid: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                precedence,
                traffic: crate::check_in::parse_traffic_count(traffic).expect("valid traffic"),
                notes: None,
                public_note: None,
                via: None,
                relayed_by: None,
            },
        }
    }

    /// A `checkin.updated` that carries a per-station note, keeping
    /// the other editable fields at their current-unchanged baseline values.
    fn updated_notes(seq: u64, at: u64, id: u128, call: &str, notes: Option<&str>) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::CheckinUpdated {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                name: None,
                location: None,
                grid: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                precedence: Precedence::Routine,
                traffic: None,
                notes: notes.map(|n| {
                    crate::check_in::parse_note(n)
                        .expect("valid")
                        .expect("non-blank")
                }),
                public_note: None,
                via: None,
                relayed_by: None,
            },
        }
    }

    /// A `checkin.updated` carrying BOTH per-station notes — a
    /// sibling of [`updated_notes`], not a rewrite of it, so the shipped
    /// staff-note cases keep their fixture unchanged.
    fn updated_both_notes(
        seq: u64,
        at: u64,
        id: u128,
        call: &str,
        notes: Option<&str>,
        public_note: Option<&str>,
    ) -> SessionEvent {
        let parse = |n: &str| {
            crate::check_in::parse_note(n)
                .expect("valid")
                .expect("non-blank")
        };
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::CheckinUpdated {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                name: None,
                location: None,
                grid: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                precedence: Precedence::Routine,
                traffic: None,
                notes: notes.map(parse),
                public_note: public_note.map(parse),
                via: None,
                relayed_by: None,
            },
        }
    }

    /// A `station.worked-set` event: `Some(id)` sets the working cursor to that
    /// entry, `None` clears it.
    fn worked_set(seq: u64, at: u64, id: Option<u128>) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::StationWorkedSet {
                check_in_id: id.map(Uuid::from_u128),
            },
        }
    }

    /// A `session.note-set` event: `Some(text)` sets the net-level note, `None`
    /// clears it.
    fn note_set(seq: u64, at: u64, note: Option<&str>) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::SessionNoteSet {
                note: note.map(|n| {
                    crate::check_in::parse_note(n)
                        .expect("valid")
                        .expect("non-blank")
                }),
            },
        }
    }

    /// A `roster.order-mode-set` event: the session-scoped roster
    /// ordering mode, REPLACE/last-write-wins like the net note.
    fn order_mode_set(seq: u64, at: u64, mode: RosterOrderMode) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::RosterOrderModeSet { mode },
        }
    }

    fn reordered(seq: u64, at: u64, order: Vec<u128>) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::RosterReordered {
                order: order.into_iter().map(Uuid::from_u128).collect(),
            },
        }
    }

    fn removed(seq: u64, at: u64, id: u128) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::CheckinRemoved {
                check_in_id: Uuid::from_u128(id),
            },
        }
    }

    /// A server-minted `checkin.enriched`: no actor, the three fills optional.
    fn enriched(
        seq: u64,
        at: u64,
        id: u128,
        name: Option<&str>,
        location: Option<&str>,
        grid: Option<&str>,
    ) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: None,
            at,
            body: SessionEventBody::CheckinEnriched {
                check_in_id: Uuid::from_u128(id),
                name: name.map(|n| {
                    crate::check_in::parse_name(n)
                        .expect("valid")
                        .expect("non-blank")
                }),
                location: location.map(|l| {
                    crate::check_in::parse_location(l)
                        .expect("valid")
                        .expect("non-blank")
                }),
                grid: grid.map(|g| crate::profile::parse_grid(g).expect("valid grid")),
                source: EnrichmentSource::Qrz,
            },
        }
    }

    fn entry(state: &SessionState, id: u128) -> &RosterEntry {
        state
            .roster
            .iter()
            .find(|e| e.check_in_id == Uuid::from_u128(id))
            .expect("the entry is on the roster")
    }

    #[test]
    fn checkin_enriched_fills_only_the_still_empty_fields_and_bumps_version() {
        // An edit that landed while the lookup ran keeps its name; the empty
        // location fills; the version bumps; the update's one correction is
        // the only one.
        let state = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_000, 1, "W1AW"),
                updated(
                    3,
                    3_000,
                    1,
                    "W1AW",
                    Some("Xavier"),
                    None,
                    None,
                    StayingStatus::InAndOut,
                ),
                enriched(4, 4_000, 1, Some("Yolanda"), Some("Lowell, MA"), None),
            ],
            0,
        );
        let e = entry(&state, 1);
        assert_eq!(e.name.as_ref().map(Name::as_str), Some("Xavier"));
        assert_eq!(
            e.location.as_ref().map(Location::as_str),
            Some("Lowell, MA")
        );
        assert_eq!(e.grid, None);
        assert_eq!(e.version, 3);
        assert_eq!(e.corrections.len(), 1);
        assert_eq!(e.corrections[0].field, CorrectionField::Name);
    }

    #[test]
    fn checkin_enriched_fills_an_empty_name_and_derives_no_correction() {
        let before = replay(&[started(1, 1_000), checkin(2, 2_000, 1, "W1AW")], 0);
        assert_eq!(entry(&before, 1).name, None);
        let s = fold(before, &enriched(3, 3_000, 1, Some("Yolanda"), None, None));
        let e = entry(&s, 1);
        assert_eq!(e.name.as_ref().map(Name::as_str), Some("Yolanda"));
        assert_eq!(e.location, None);
        assert_eq!(e.version, 2);
        assert!(e.corrections.is_empty());
    }

    #[test]
    fn checkin_enriched_over_a_full_entry_changes_no_field_and_still_bumps_version() {
        // The fold rule stands alone: a payload that fills nothing is still a
        // bump. The write path never appends one, which is the other half.
        let add = SessionEvent {
            seq: 2,
            actor_id: Some(Uuid::from_u128(200)),
            at: 2_000,
            body: SessionEventBody::CheckinAdded {
                check_in_id: Uuid::from_u128(1),
                callsign: callsign("W1AW"),
                client_event_id: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                name: crate::check_in::parse_name("Ada").expect("valid"),
                location: crate::check_in::parse_location("Boston").expect("valid"),
                grid: Some(crate::profile::parse_grid("FN42").expect("valid")),
                source: CheckInSource::Staff,
                via: None,
                relayed_by: None,
                added_by_callsign: None,
            },
        };
        let state = replay(
            &[
                started(1, 1_000),
                add,
                enriched(3, 3_000, 1, Some("Bob"), Some("Cambridge"), Some("FN31")),
            ],
            0,
        );
        let e = entry(&state, 1);
        assert_eq!(e.name.as_ref().map(Name::as_str), Some("Ada"));
        assert_eq!(e.location.as_ref().map(Location::as_str), Some("Boston"));
        assert_eq!(e.grid.as_ref().map(Grid::as_str), Some("FN42"));
        assert_eq!(e.version, 2);
        assert!(e.corrections.is_empty());
    }

    #[test]
    fn checkin_enriched_for_a_removed_id_is_a_no_op() {
        let before = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_000, 1, "W1AW"),
                checkin(3, 3_000, 2, "K2ABC"),
                removed(4, 4_000, 1),
            ],
            0,
        );
        let after = fold(
            before.clone(),
            &enriched(5, 5_000, 1, Some("Gone"), Some("Nowhere"), Some("AA00")),
        );
        assert_eq!(after.roster, before.roster, "no row grows or changes");
        assert_eq!(after.last_seq, 5, "the cursor still advances");
    }

    #[test]
    fn checkin_enriched_applies_after_close() {
        // The fold reads no lifecycle; the write guard is what refuses a late
        // answer on a closed session, and it is not this layer's.
        let state = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_000, 1, "W1AW"),
                closed(3, 3_000),
                enriched(4, 4_000, 1, None, None, Some("FN31pr")),
            ],
            0,
        );
        assert_eq!(state.lifecycle, SessionLifecycle::Closed);
        let e = entry(&state, 1);
        assert_eq!(e.grid.as_ref().map(Grid::as_str), Some("FN31pr"));
        assert_eq!(e.version, 2);
    }

    #[test]
    fn checkin_enriched_derives_no_correction_moves_no_cursor_and_keeps_order_seq() {
        let before = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_000, 1, "W1AW"),
                checkin(3, 3_000, 2, "K2ABC"),
                worked_set(4, 4_000, Some(2)),
            ],
            0,
        );
        let after = fold(
            before.clone(),
            &enriched(
                5,
                5_000,
                1,
                Some("Fred"),
                Some("Scottsdale, AZ"),
                Some("DM32af"),
            ),
        );
        let e = entry(&after, 1);
        assert_eq!(e.version, 2, "the fill applied");
        assert!(e.corrections.is_empty());
        assert_eq!(after.working_check_in_id, before.working_check_in_id);
        assert_eq!(after.order_seq, before.order_seq);
        assert_eq!(after.roll_seq, before.roll_seq);
        assert_eq!(
            after
                .roster
                .iter()
                .map(|e| e.check_in_id)
                .collect::<Vec<_>>(),
            before
                .roster
                .iter()
                .map(|e| e.check_in_id)
                .collect::<Vec<_>>(),
        );
    }

    /// A `station.blocked` event: the NCS blocked an account from re-checking-in
    /// for the rest of the session.
    fn blocked(seq: u64, at: u64, account: u128) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::StationBlocked {
                account_id: Uuid::from_u128(account),
            },
        }
    }

    #[test]
    fn station_blocked_adds_the_account_to_the_blocklist() {
        // The blocked account is folded into the session's
        // blocklist so the self-check-in path can refuse it.
        let s = replay(&[started(1, 1_000), blocked(2, 2_000, 500)], 0);
        assert_eq!(s.blocked_account_ids, vec![Uuid::from_u128(500)]);
    }

    #[test]
    fn station_blocked_is_deduped_on_repeat() {
        // Folding the same account twice keeps a single entry — the blocklist is a
        // deduped set (append-if-absent), mirroring the roster add-dedupe posture.
        let s = replay(
            &[
                started(1, 1_000),
                blocked(2, 2_000, 500),
                blocked(3, 3_000, 500),
            ],
            0,
        );
        assert_eq!(s.blocked_account_ids, vec![Uuid::from_u128(500)]);
    }

    #[test]
    fn distinct_blocked_accounts_all_accumulate() {
        let s = replay(
            &[
                started(1, 1_000),
                blocked(2, 2_000, 500),
                blocked(3, 3_000, 501),
            ],
            0,
        );
        assert_eq!(
            s.blocked_account_ids,
            vec![Uuid::from_u128(500), Uuid::from_u128(501)]
        );
    }

    #[test]
    fn an_unrelated_event_leaves_the_blocklist_unchanged() {
        let s = replay(
            &[
                started(1, 1_000),
                blocked(2, 2_000, 500),
                checkin(3, 3_000, 42, "W1AW"),
            ],
            0,
        );
        assert_eq!(s.blocked_account_ids, vec![Uuid::from_u128(500)]);
    }

    #[test]
    fn a_fresh_session_has_an_empty_blocklist() {
        // The block is fold-derived from THIS session's own log: a
        // session with no block events (a fresh session for the same net) starts
        // with an empty blocklist — the block is session-scoped and ephemeral.
        let s = replay(&[started(1, 1_000)], 0);
        assert!(s.blocked_account_ids.is_empty());
        assert!(SessionState::default().blocked_account_ids.is_empty());
    }

    #[test]
    fn checkin_added_defaults_precedence_to_routine_and_traffic_to_none() {
        // Precedence/traffic are edit-only; a fresh check-in carries the
        // conservative Routine default and no declared traffic.
        let s = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        assert_eq!(s.roster[0].precedence, Precedence::Routine);
        assert_eq!(s.roster[0].traffic, None);
    }

    #[test]
    fn checkin_updated_replaces_precedence_and_traffic_and_derives_a_correction_for_each() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                updated_precedence(3, 3_000, 42, "W1AW", Precedence::Emergency, Some(3)),
            ],
            0,
        );
        let entry = &s.roster[0];
        assert_eq!(entry.precedence, Precedence::Emergency);
        assert_eq!(entry.traffic.map(|t| t.get()), Some(3));
        // Version bumped once past the add's 1.
        assert_eq!(entry.version, 2);
        // A correction was derived for precedence (Routine -> Emergency) and for
        // traffic (none -> 3), appended AFTER the existing five field checks.
        let precedence_corr = entry
            .corrections
            .iter()
            .find(|c| c.field == CorrectionField::Precedence)
            .expect("precedence correction");
        assert_eq!(text_of(precedence_corr.from.as_ref()), Some("routine"));
        assert_eq!(text_of(precedence_corr.to.as_ref()), Some("emergency"));
        let traffic_corr = entry
            .corrections
            .iter()
            .find(|c| c.field == CorrectionField::Traffic)
            .expect("traffic correction");
        assert_eq!(traffic_corr.from, None);
        assert_eq!(text_of(traffic_corr.to.as_ref()), Some("3"));
    }

    #[test]
    fn checkin_updated_with_unchanged_precedence_and_traffic_derives_no_correction_for_them() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                // Same defaults (Routine / no traffic) as the add.
                updated_precedence(3, 3_000, 42, "W1AW", Precedence::Routine, None),
            ],
            0,
        );
        let corr = &s.roster[0].corrections;
        assert!(!corr.iter().any(|c| c.field == CorrectionField::Precedence));
        assert!(!corr.iter().any(|c| c.field == CorrectionField::Traffic));
    }

    #[test]
    fn roster_reordered_applies_the_given_permutation() {
        // Three check-ins added in insertion order 42, 43, 44; a reorder puts
        // them in 44, 42, 43 sequence — the fold applies the permutation verbatim.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                checkin(4, 2_300, 44, "K1XYZ"),
                reordered(5, 3_000, vec![44, 42, 43]),
            ],
            0,
        );
        let ids: Vec<_> = s.roster.iter().map(|e| e.check_in_id).collect();
        assert_eq!(
            ids,
            vec![
                Uuid::from_u128(44),
                Uuid::from_u128(42),
                Uuid::from_u128(43)
            ]
        );
        // added_at is preserved so check-in order stays recoverable.
        let by_id = |id: u128| {
            s.roster
                .iter()
                .find(|e| e.check_in_id == Uuid::from_u128(id))
                .expect("present")
                .added_at
        };
        assert_eq!(by_id(42), 2_100);
        assert_eq!(by_id(44), 2_300);
    }

    #[test]
    fn roster_reordered_keeps_unlisted_entries_and_ignores_unknown_ids() {
        // Only 43 is named; 42 and 44 (unlisted) keep their current relative
        // order, appended AFTER the named ones. An unknown id (999) is ignored.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                checkin(4, 2_300, 44, "K1XYZ"),
                reordered(5, 3_000, vec![999, 43]),
            ],
            0,
        );
        let ids: Vec<_> = s.roster.iter().map(|e| e.check_in_id).collect();
        assert_eq!(
            ids,
            vec![
                Uuid::from_u128(43),
                Uuid::from_u128(42),
                Uuid::from_u128(44)
            ]
        );
    }

    #[test]
    fn roster_reordered_does_not_bump_version_or_derive_corrections() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                reordered(4, 3_000, vec![43, 42]),
            ],
            0,
        );
        for entry in &s.roster {
            assert_eq!(entry.version, 1);
            assert!(entry.corrections.is_empty());
        }
        assert_eq!(s.last_seq, 4);
    }

    #[test]
    fn non_advancing_roster_reordered_is_inert() {
        let base = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
            ],
            0,
        );
        // seq <= last_seq: the reorder is absorbed as a no-op, order unchanged.
        let stale = fold(base.clone(), &reordered(3, 9_999, vec![43, 42]));
        assert_eq!(stale, base);
    }

    #[test]
    fn a_check_in_added_after_a_reorder_appends_at_the_end() {
        // A station checking in after a reorder lands last until the next reorder
        // — check-in order stays recoverable from added_at.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                reordered(4, 3_000, vec![43, 42]),
                checkin(5, 4_000, 44, "K1XYZ"),
            ],
            0,
        );
        let ids: Vec<_> = s.roster.iter().map(|e| e.check_in_id).collect();
        assert_eq!(
            ids,
            vec![
                Uuid::from_u128(43),
                Uuid::from_u128(42),
                Uuid::from_u128(44)
            ]
        );
    }

    #[test]
    fn order_by_precedence_is_a_stable_sort_emergency_priority_routine() {
        // Build a roster with mixed precedence in a deliberate insertion order,
        // then assert the stable sort outcome (not text).
        let mut state = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 1, "W1AW"),  // routine (default)
                checkin(3, 2_200, 2, "N1CCK"), // -> emergency
                checkin(4, 2_300, 3, "K1XYZ"), // routine
                checkin(5, 2_400, 4, "W2ABC"), // -> emergency
                checkin(6, 2_500, 5, "K5DEF"), // -> priority
            ],
            0,
        );
        state = fold(
            state,
            &updated_precedence(7, 3_000, 2, "N1CCK", Precedence::Emergency, None),
        );
        state = fold(
            state,
            &updated_precedence(8, 3_100, 4, "W2ABC", Precedence::Emergency, None),
        );
        state = fold(
            state,
            &updated_precedence(9, 3_200, 5, "K5DEF", Precedence::Priority, None),
        );

        let order = order_by_precedence(&state.roster);
        // Emergency tier first (ids 2 then 4 — their insertion order preserved),
        // then Priority (id 5), then Routine (ids 1 then 3 — insertion order).
        assert_eq!(
            order,
            vec![
                Uuid::from_u128(2),
                Uuid::from_u128(4),
                Uuid::from_u128(5),
                Uuid::from_u128(1),
                Uuid::from_u128(3),
            ]
        );
    }
    #[test]
    fn partition_worked_last_sinks_worked_entries_keeping_each_group_stable() {
        // A STABLE partition on `worked` — unworked first,
        // worked after, each group keeping the relative order it was handed.
        let mut state = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 1, "W1AW"),
                checkin(3, 2_200, 2, "N1CCK"),
                checkin(4, 2_300, 3, "K1XYZ"),
                checkin(5, 2_400, 4, "W2ABC"),
            ],
            0,
        );
        // Work 1 → 2 → 3, then clear: 1, 2 and 3 end up worked; 4 never was.
        state = fold(state, &worked_set(6, 3_000, Some(1)));
        state = fold(state, &worked_set(7, 3_100, Some(2)));
        state = fold(state, &worked_set(8, 3_200, Some(3)));
        state = fold(state, &worked_set(9, 3_300, None));

        let current: Vec<Uuid> = state.roster.iter().map(|e| e.check_in_id).collect();
        assert_eq!(
            partition_worked_last(&state.roster, state.working_check_in_id, &current),
            vec![
                Uuid::from_u128(4),
                Uuid::from_u128(1),
                Uuid::from_u128(2),
                Uuid::from_u128(3),
            ]
        );
    }

    #[test]
    fn partition_worked_last_is_stable_at_a_real_net_size() {
        // The stability property, exercised over a roster large enough that an
        // UNSTABLE sort is actually distinguishable from a stable one. Measured
        // 2026-08-29 by substituting `sort_unstable_by_key` for the partition:
        // a 4-station and a 30-station fixture BOTH still passed (the standard
        // library's unstable sort falls back to an insertion sort on short
        // slices, so it is stable in practice there); at 120 it failed. A small
        // fixture therefore cannot pin this property, however obvious it looks.
        let mut events = vec![started(1, 1_000)];
        for i in 0..120u128 {
            events.push(checkin(2 + i as u64, 2_000 + i as u64, i + 1, "W1AW"));
        }
        let mut state = replay(&events, 0);
        // Work every THIRD station, then clear, so worked and unworked interleave
        // across the whole roster rather than clustering at one end.
        let mut seq = 100;
        for i in (0..120u128).step_by(3) {
            state = fold(state, &worked_set(seq, 5_000 + seq, Some(i + 1)));
            seq += 1;
        }
        state = fold(state, &worked_set(seq, 5_000 + seq, None));

        let current: Vec<Uuid> = state.roster.iter().map(|e| e.check_in_id).collect();
        let order = partition_worked_last(&state.roster, state.working_check_in_id, &current);
        let expected_unworked: Vec<Uuid> = current
            .iter()
            .filter(|id| {
                !state
                    .roster
                    .iter()
                    .find(|e| e.check_in_id == **id)
                    .expect("on roster")
                    .worked()
            })
            .copied()
            .collect();
        let expected_worked: Vec<Uuid> = current
            .iter()
            .filter(|id| {
                state
                    .roster
                    .iter()
                    .find(|e| e.check_in_id == **id)
                    .expect("on roster")
                    .worked()
            })
            .copied()
            .collect();
        assert_eq!(
            order,
            expected_unworked
                .into_iter()
                .chain(expected_worked)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn partition_worked_last_returns_a_total_permutation() {
        // The returned order names every entry exactly once — the fold
        // applies it as a permutation, so a lossy result would silently drop rows.
        let mut state = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 1, "W1AW"),
                checkin(3, 2_200, 2, "N1CCK"),
                checkin(4, 2_300, 3, "K1XYZ"),
            ],
            0,
        );
        state = fold(state, &worked_set(5, 3_000, Some(2)));
        state = fold(state, &worked_set(6, 3_100, Some(3)));

        let current: Vec<Uuid> = state.roster.iter().map(|e| e.check_in_id).collect();
        let order = partition_worked_last(&state.roster, state.working_check_in_id, &current);
        assert_eq!(order.len(), current.len());
        let mut sorted_order = order.clone();
        sorted_order.sort();
        let mut sorted_current = current.clone();
        sorted_current.sort();
        assert_eq!(sorted_order, sorted_current);
    }

    #[test]
    fn precedence_then_partition_orders_within_each_group_never_across_it() {
        // Worked-sink is the OUTER key, precedence the INNER one: the view
        // partitions whatever base a precedence reorder recorded, so no second
        // "precedence mode is active" flag exists or is needed.
        let mut state = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 1, "W1AW"),  // routine
                checkin(3, 2_200, 2, "N1CCK"), // -> emergency
                checkin(4, 2_300, 3, "K1XYZ"), // routine
                checkin(5, 2_400, 4, "W2ABC"), // -> emergency
                checkin(6, 2_500, 5, "K5DEF"), // -> priority
            ],
            0,
        );
        state = fold(
            state,
            &updated_precedence(7, 3_000, 2, "N1CCK", Precedence::Emergency, None),
        );
        state = fold(
            state,
            &updated_precedence(8, 3_100, 4, "W2ABC", Precedence::Emergency, None),
        );
        state = fold(
            state,
            &updated_precedence(9, 3_200, 5, "K5DEF", Precedence::Priority, None),
        );
        // Work 1, then 2, then 3: 1 and 2 are worked; 3 holds the cursor.
        state = fold(state, &worked_set(10, 4_000, Some(1)));
        state = fold(state, &worked_set(11, 4_100, Some(2)));
        state = fold(state, &worked_set(12, 4_200, Some(3)));

        let by_precedence = order_by_precedence(&state.roster);
        let composed =
            partition_worked_last(&state.roster, state.working_check_in_id, &by_precedence);
        // Unworked group in precedence order (emergency 4, priority 5, routine 3),
        // then the worked group in precedence order (emergency 2, routine 1).
        assert_eq!(
            composed,
            vec![
                Uuid::from_u128(4),
                Uuid::from_u128(5),
                Uuid::from_u128(3),
                Uuid::from_u128(2),
                Uuid::from_u128(1),
            ]
        );
    }

    #[test]
    fn the_currently_working_station_stays_in_the_unworked_group() {
        // In the FIRST round the entry holding the cursor has never been
        // left behind, so it is not yet `worked` and the partition leaves it
        // with the unworked group on the flag alone. That is only half the
        // property — moving the cursor onto an entry never touches its
        // outcome, so from round 2 on the cursor can sit on an already-worked
        // entry and the exemption in `partition_worked_last` is what keeps it
        // there. See
        // `a_second_round_keeps_the_station_being_worked_out_of_the_worked_group`.
        let mut state = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 1, "W1AW"),
                checkin(3, 2_200, 2, "N1CCK"),
                checkin(4, 2_300, 3, "K1XYZ"),
            ],
            0,
        );
        state = fold(state, &worked_set(5, 3_000, Some(1)));
        state = fold(state, &worked_set(6, 3_100, Some(2)));

        let current: Vec<Uuid> = state.roster.iter().map(|e| e.check_in_id).collect();
        let order = partition_worked_last(&state.roster, state.working_check_in_id, &current);
        assert_eq!(state.working_check_in_id, Some(Uuid::from_u128(2)));
        assert_eq!(
            order,
            vec![Uuid::from_u128(2), Uuid::from_u128(3), Uuid::from_u128(1),]
        );
    }

    #[test]
    fn a_second_round_keeps_the_station_being_worked_out_of_the_worked_group() {
        // A cursor move never clears an outcome: re-working a station with
        // `station.worked-set` leaves its `Worked`, so from round 2 onward the
        // entry HOLDING the cursor is itself `worked`. A partition that reads
        // `worked` alone
        // therefore sinks the station the NCS is working RIGHT NOW into the
        // collapsed group — invisible on a default page load.
        let mut state = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 1, "W1AW"),
                checkin(3, 2_200, 2, "N1CCK"),
                checkin(4, 2_300, 3, "K1XYZ"),
            ],
            0,
        );
        // Round 1: work A, then B — which leaves A behind and sinks it.
        state = fold(state, &worked_set(5, 3_000, Some(1)));
        state = fold(state, &worked_set(6, 3_100, Some(2)));
        state = fold(state, &reordered(7, 3_150, vec![2, 3, 1]));
        // Round 2: the NCS calls A back. B is left behind; A re-holds the cursor
        // while still carrying the `worked` flag round 1 gave it.
        state = fold(state, &worked_set(8, 4_000, Some(1)));
        let a = state
            .roster
            .iter()
            .find(|e| e.check_in_id == Uuid::from_u128(1))
            .expect("A is on the roster");
        assert!(a.worked(), "re-working a station never clears its outcome");

        let current: Vec<Uuid> = state.roster.iter().map(|e| e.check_in_id).collect();
        let order = partition_worked_last(&state.roster, state.working_check_in_id, &current);
        // C still awaits its turn, so it heads the unworked group; A follows it
        // there because it holds the cursor; only B — worked and left — sinks.
        assert_eq!(
            order,
            vec![Uuid::from_u128(3), Uuid::from_u128(1), Uuid::from_u128(2)]
        );
        // The load-bearing half, stated independently of the exact permutation:
        // the station being worked is NOT in the trailing worked run.
        let worked_run: Vec<Uuid> = order
            .iter()
            .rev()
            .take_while(|id| {
                state
                    .roster
                    .iter()
                    .find(|e| e.check_in_id == **id)
                    .is_some_and(|e| e.worked())
                    && state.working_check_in_id != Some(**id)
            })
            .copied()
            .collect();
        assert!(
            !worked_run.contains(&Uuid::from_u128(1)),
            "the station holding the cursor must never sink into the worked group"
        );
    }

    #[test]
    fn roster_order_mode_set_replaces_last_write_wins_from_a_manual_default() {
        // The mode is durable session-scoped state folded from its own
        // event, mirroring `session.note-set` → `net_note`. Every historical
        // session folds to `Manual`, so nothing that shipped changes behaviour.
        assert_eq!(
            SessionState::default().roster_order_mode,
            RosterOrderMode::Manual
        );
        let s = replay(
            &[
                started(1, 1_000),
                order_mode_set(2, 2_000, RosterOrderMode::WorkedSink),
            ],
            0,
        );
        assert_eq!(s.roster_order_mode, RosterOrderMode::WorkedSink);
        let s2 = fold(s, &order_mode_set(3, 3_000, RosterOrderMode::Manual));
        assert_eq!(s2.roster_order_mode, RosterOrderMode::Manual);
    }

    #[test]
    fn the_roster_order_mode_is_inert_in_the_fold() {
        // No fold arm reads the mode and no fold arm sorts. Replaying a
        // log that carries mode changes must yield the SAME roster order, worked
        // flags and cursor as the same log with those events stripped out — the
        // ordering only ever arrives as a recorded permutation, which is what
        // keeps replay deterministic against later precedence edits.
        let with_mode = vec![
            started(1, 1_000),
            checkin(2, 2_100, 1, "W1AW"),
            checkin(3, 2_200, 2, "N1CCK"),
            checkin(4, 2_300, 3, "K1XYZ"),
            order_mode_set(5, 3_000, RosterOrderMode::WorkedSink),
            worked_set(6, 3_100, Some(1)),
            worked_set(7, 3_200, Some(2)),
            reordered(8, 3_300, vec![3, 2, 1]),
            order_mode_set(9, 3_400, RosterOrderMode::Manual),
            checkin(10, 3_500, 4, "W2ABC"),
        ];
        let without_mode: Vec<SessionEvent> = with_mode
            .iter()
            .filter(|e| !matches!(e.body, SessionEventBody::RosterOrderModeSet { .. }))
            .cloned()
            .collect();

        let folded = replay(&with_mode, 0);
        let stripped = replay(&without_mode, 0);
        assert_eq!(
            folded
                .roster
                .iter()
                .map(|e| e.check_in_id)
                .collect::<Vec<_>>(),
            stripped
                .roster
                .iter()
                .map(|e| e.check_in_id)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            folded.roster.iter().map(|e| e.worked()).collect::<Vec<_>>(),
            stripped
                .roster
                .iter()
                .map(|e| e.worked())
                .collect::<Vec<_>>()
        );
        assert_eq!(folded.working_check_in_id, stripped.working_check_in_id);
        // Forcing the field to its default leaves the projection byte-identical
        // apart from the field itself — nothing downstream of the fold read it.
        let mut forced = folded.clone();
        forced.roster_order_mode = RosterOrderMode::default();
        forced.last_seq = stripped.last_seq;
        assert_eq!(forced.roster, stripped.roster);
    }

    #[test]
    fn checkin_added_starts_at_version_one_with_no_corrections() {
        let s = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        assert_eq!(s.roster[0].version, 1);
        assert!(s.roster[0].corrections.is_empty());
        assert_eq!(s.roster[0].name, None);
        assert_eq!(s.roster[0].location, None);
    }

    #[test]
    fn checkin_updated_replaces_editable_fields_and_bumps_version() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                updated(
                    3,
                    3_000,
                    42,
                    "W1AX",
                    Some("Maria"),
                    Some("Hartford, CT"),
                    Some("599"),
                    StayingStatus::StayingForComments,
                ),
            ],
            0,
        );
        assert_eq!(s.roster.len(), 1);
        let entry = &s.roster[0];
        assert_eq!(entry.callsign, callsign("W1AX"));
        assert_eq!(entry.name.as_ref().map(|n| n.as_str()), Some("Maria"));
        assert_eq!(
            entry.location.as_ref().map(|l| l.as_str()),
            Some("Hartford, CT")
        );
        assert_eq!(
            entry.signal_report.as_ref().map(|r| r.as_str()),
            Some("599")
        );
        assert_eq!(entry.staying, StayingStatus::StayingForComments);
        // Version bumped once past the add's `1`.
        assert_eq!(entry.version, 2);
    }

    #[test]
    fn checkin_updated_derives_a_correction_per_changed_field_only() {
        let s = replay(
            &[
                started(1, 1_000),
                // Add with a report already set, so the report change is old->new.
                SessionEvent {
                    seq: 2,
                    actor_id: Some(Uuid::from_u128(200)),
                    at: 2_500,
                    body: SessionEventBody::CheckinAdded {
                        check_in_id: Uuid::from_u128(42),
                        callsign: callsign("W1AW"),
                        client_event_id: None,
                        signal_report: Some(report("339")),
                        staying: StayingStatus::InAndOut,
                        name: None,
                        location: None,
                        grid: None,
                        source: CheckInSource::Staff,
                        via: None,
                        relayed_by: None,
                        added_by_callsign: None,
                    },
                },
                // Change callsign + report; keep staying the same (no annotation).
                updated(
                    3,
                    3_000,
                    42,
                    "W1AX",
                    None,
                    None,
                    Some("599"),
                    StayingStatus::InAndOut,
                ),
            ],
            0,
        );
        let corr = &s.roster[0].corrections;
        // Exactly two: callsign and signal-report changed; staying did not, and
        // name/location stayed None (unchanged) so neither annotates.
        assert_eq!(corr.len(), 2);
        assert_eq!(corr[0].field, CorrectionField::Callsign);
        assert_eq!(text_of(corr[0].from.as_ref()), Some("W1AW"));
        assert_eq!(text_of(corr[0].to.as_ref()), Some("W1AX"));
        assert_eq!(corr[0].at, 3_000);
        assert_eq!(corr[1].field, CorrectionField::SignalReport);
        assert_eq!(text_of(corr[1].from.as_ref()), Some("339"));
        assert_eq!(text_of(corr[1].to.as_ref()), Some("599"));
    }

    #[test]
    fn checkin_updated_with_all_fields_unchanged_derives_no_correction() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                // Same callsign, still no name/location/report, same staying.
                updated(
                    3,
                    3_000,
                    42,
                    "W1AW",
                    None,
                    None,
                    None,
                    StayingStatus::InAndOut,
                ),
            ],
            0,
        );
        assert!(s.roster[0].corrections.is_empty());
        // Version still bumps even with no field change (an edit event applied).
        assert_eq!(s.roster[0].version, 2);
    }

    #[test]
    fn checkin_updated_on_an_absent_id_is_a_no_op() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                updated(
                    3,
                    3_000,
                    999,
                    "N0BODY",
                    None,
                    None,
                    None,
                    StayingStatus::InAndOut,
                ),
            ],
            0,
        );
        assert_eq!(s.roster.len(), 1);
        assert_eq!(s.roster[0].callsign, callsign("W1AW"));
        assert_eq!(s.roster[0].version, 1);
        assert_eq!(s.last_seq, 3);
    }

    #[test]
    fn checkin_removed_drops_the_row_and_absent_id_is_a_no_op() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                checkin(3, 3_000, 43, "N1CCK"),
                removed(4, 4_000, 42),
            ],
            0,
        );
        assert_eq!(s.roster.len(), 1);
        assert_eq!(s.roster[0].check_in_id, Uuid::from_u128(43));
        // A remove of an already-absent id is inert (still advances the cursor).
        let s2 = fold(s.clone(), &removed(5, 5_000, 999));
        assert_eq!(s2.roster.len(), 1);
        assert_eq!(s2.last_seq, 5);
    }

    #[test]
    fn a_removed_entry_re_added_at_a_new_seq_reappears_fresh() {
        // The append-only log retains history; the projected roster drops then
        // re-adds. The re-add starts a fresh version-1 entry.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                removed(3, 3_000, 42),
                checkin(4, 4_000, 42, "W1AW"),
            ],
            0,
        );
        assert_eq!(s.roster.len(), 1);
        assert_eq!(s.roster[0].version, 1);
    }

    #[test]
    fn non_advancing_seq_is_inert_for_the_new_kinds_too() {
        let base = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        // seq <= last_seq: both new kinds are absorbed as no-ops.
        let stale_update = fold(
            base.clone(),
            &updated(
                2,
                9_999,
                42,
                "W9XX",
                None,
                None,
                None,
                StayingStatus::StayingForComments,
            ),
        );
        let stale_remove = fold(base.clone(), &removed(1, 9_999, 42));
        assert_eq!(stale_update, base);
        assert_eq!(stale_remove, base);
    }

    #[test]
    fn default_state_is_empty_scheduled_with_zero_cursor() {
        let s = SessionState::default();
        assert_eq!(s.lifecycle, SessionLifecycle::Scheduled);
        assert_eq!(s.last_seq, 0);
        assert!(s.roster.is_empty());
        assert_eq!(s.started_at, None);
        assert!(s.connection_frequencies.is_empty());
    }

    #[test]
    fn session_started_sets_live_start_and_provenance_and_no_frequency() {
        let s = fold(SessionState::default(), &started(1, 1_000));
        assert_eq!(s.lifecycle, SessionLifecycle::Live);
        assert_eq!(s.started_at, Some(1_000));
        // Starting a session moves no frequency. An internet-only
        // net has none to give, and an RF one is already on the frequency its
        // frozen connection snapshot records.
        assert!(s.connection_frequencies.is_empty());
        assert_eq!(s.definition_id, Some(Uuid::from_u128(7)));
        assert_eq!(s.definition_version, Some(3));
        assert_eq!(s.last_seq, 1);
    }

    #[test]
    fn frequency_changed_moves_only_the_connection_it_names() {
        // The event addresses ONE connection, so the fold never
        // has to infer which entry of the snapshot's set it mutates — and a
        // three-way net does not have all three frequencies rewritten by one
        // QSY on one of them.
        let s = replay(
            &[
                started(1, 1_000),
                freq(2, 2_000, 1, 7_200_000),
                freq(3, 3_000, 2, 14_300_000),
                freq(4, 4_000, 1, 7_250_000),
            ],
            0,
        );
        assert_eq!(
            s.connection_frequencies.get(&connection(1)),
            Some(&7_250_000)
        );
        assert_eq!(
            s.connection_frequencies.get(&connection(2)),
            Some(&14_300_000)
        );
        assert_eq!(s.connection_frequencies.get(&connection(3)), None);
        assert_eq!(s.lifecycle, SessionLifecycle::Live);
        assert_eq!(s.last_seq, 4);
    }

    #[test]
    fn checkin_added_appends_one_roster_row_with_envelope_provenance() {
        let s = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        assert_eq!(s.roster.len(), 1);
        let entry = &s.roster[0];
        assert_eq!(entry.check_in_id, Uuid::from_u128(42));
        assert_eq!(entry.callsign, callsign("W1AW"));
        assert_eq!(entry.added_at, 2_500);
        assert_eq!(entry.added_by, Some(Uuid::from_u128(200)));
    }

    #[test]
    fn checkin_added_projects_signal_report_and_staying_onto_the_roster() {
        // The fold surfaces the two additive fields verbatim onto
        // the roster entry. A staff report + staying-for-comments.
        let report = crate::check_in::parse_signal_report("599")
            .expect("valid")
            .expect("non-blank");
        let s = replay(
            &[
                started(1, 1_000),
                SessionEvent {
                    seq: 2,
                    actor_id: Some(Uuid::from_u128(200)),
                    at: 2_500,
                    body: SessionEventBody::CheckinAdded {
                        check_in_id: Uuid::from_u128(42),
                        callsign: callsign("W1AW"),
                        client_event_id: None,
                        signal_report: Some(report.clone()),
                        staying: StayingStatus::StayingForComments,
                        name: None,
                        location: None,
                        grid: None,
                        source: CheckInSource::Staff,
                        via: None,
                        relayed_by: None,
                        added_by_callsign: None,
                    },
                },
            ],
            0,
        );
        assert_eq!(s.roster.len(), 1);
        assert_eq!(s.roster[0].signal_report, Some(report));
        assert_eq!(s.roster[0].staying, StayingStatus::StayingForComments);
    }

    #[test]
    fn checkin_added_projects_name_and_location_onto_the_roster() {
        // The prefilled identity fields committed at add time are projected
        // verbatim onto the roster entry, unlike a field-less add, which still
        // folds them to None (see the test below).
        let s = replay(
            &[
                started(1, 1_000),
                checkin_named(2, 2_500, 42, "W1AW", Some("Maria"), Some("Hartford, CT")),
            ],
            0,
        );
        assert_eq!(s.roster.len(), 1);
        assert_eq!(s.roster[0].name.as_ref().map(|n| n.as_str()), Some("Maria"));
        assert_eq!(
            s.roster[0].location.as_ref().map(|l| l.as_str()),
            Some("Hartford, CT")
        );
        // Identity only: version stays 1 and NO corrections derive at add.
        assert_eq!(s.roster[0].version, 1);
        assert!(s.roster[0].corrections.is_empty());
    }

    #[test]
    fn a_field_less_checkin_added_folds_name_and_location_to_none() {
        // A callsign-only add carries no name or location and folds both to
        // None.
        let s = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        assert_eq!(s.roster[0].name, None);
        assert_eq!(s.roster[0].location, None);
    }

    #[test]
    fn a_named_add_then_an_edit_still_replaces_name_and_location_and_derives_corrections() {
        // A checkin.updated REPLACEs name/location and derives a correction when
        // they change from the add-time values.
        let s = replay(
            &[
                started(1, 1_000),
                checkin_named(2, 2_500, 42, "W1AW", Some("Maria"), Some("Hartford, CT")),
                updated(
                    3,
                    3_000,
                    42,
                    "W1AW",
                    Some("Maria K."),
                    Some("New Haven, CT"),
                    None,
                    StayingStatus::InAndOut,
                ),
            ],
            0,
        );
        let entry = &s.roster[0];
        assert_eq!(entry.name.as_ref().map(|n| n.as_str()), Some("Maria K."));
        assert_eq!(
            entry.location.as_ref().map(|l| l.as_str()),
            Some("New Haven, CT")
        );
        assert_eq!(entry.version, 2);
        // A correction was derived for the changed name (Maria -> Maria K.)…
        let name_corr = entry
            .corrections
            .iter()
            .find(|c| c.field == CorrectionField::Name)
            .expect("name correction");
        assert_eq!(text_of(name_corr.from.as_ref()), Some("Maria"));
        assert_eq!(text_of(name_corr.to.as_ref()), Some("Maria K."));
        // …and for the changed location.
        let loc_corr = entry
            .corrections
            .iter()
            .find(|c| c.field == CorrectionField::Location)
            .expect("location correction");
        assert_eq!(text_of(loc_corr.from.as_ref()), Some("Hartford, CT"));
        assert_eq!(text_of(loc_corr.to.as_ref()), Some("New Haven, CT"));
    }

    // --- The per-check-in Maidenhead grid ----------------

    #[test]
    fn checkin_added_projects_a_grid_onto_the_roster_row() {
        // The grid is a SECOND, independent field alongside
        // the free-text location — both are set on the SAME add and both survive
        // the fold, which is what makes grid distinct from location.
        let s = replay(
            &[
                started(1, 1_000),
                checkin_located(2, 2_500, 42, "W1AW", Some("Hartford, CT"), Some("FN31pr")),
            ],
            0,
        );
        assert_eq!(s.roster.len(), 1);
        assert_eq!(
            s.roster[0].location.as_ref().map(|l| l.as_str()),
            Some("Hartford, CT")
        );
        assert_eq!(
            s.roster[0].grid.as_ref().map(|g| g.as_str()),
            Some("FN31pr")
        );
        // Identity only: version stays 1 and NO correction derives at add.
        assert_eq!(s.roster[0].version, 1);
        assert!(s.roster[0].corrections.is_empty());
    }

    #[test]
    fn checkin_updated_replaces_the_grid_and_derives_a_grid_correction() {
        // An edit REPLACEs the grid and derives exactly one
        // Grid correction — and it sits BETWEEN the location and signal-report
        // corrections, the ordinal position the TS reducer mirrors byte-for-byte.
        let s = replay(
            &[
                started(1, 1_000),
                checkin_located(2, 2_500, 42, "W1AW", Some("Hartford, CT"), Some("FN31")),
                // Change location, grid AND report in ONE edit so the derived
                // vector actually contains all three and the ordering is testable.
                updated_grid(
                    3,
                    3_000,
                    42,
                    "W1AW",
                    Some("New Haven, CT"),
                    Some("FN42"),
                    Some("599"),
                ),
            ],
            0,
        );
        let entry = &s.roster[0];
        assert_eq!(entry.grid.as_ref().map(|g| g.as_str()), Some("FN42"));
        assert_eq!(entry.version, 2);
        let fields: Vec<CorrectionField> = entry.corrections.iter().map(|c| c.field).collect();
        assert_eq!(
            fields,
            vec![
                CorrectionField::Location,
                CorrectionField::Grid,
                CorrectionField::SignalReport,
            ],
            "grid annotates between location and signal-report"
        );
        let grid_corr = entry
            .corrections
            .iter()
            .find(|c| c.field == CorrectionField::Grid)
            .expect("grid correction");
        assert_eq!(text_of(grid_corr.from.as_ref()), Some("FN31"));
        assert_eq!(text_of(grid_corr.to.as_ref()), Some("FN42"));
        assert_eq!(grid_corr.at, 3_000);
    }

    #[test]
    fn clearing_a_grid_derives_a_correction_to_none() {
        // A cleared grid is `None` (absent), not `""`, and the
        // annotation records the clear.
        let s = replay(
            &[
                started(1, 1_000),
                checkin_located(2, 2_500, 42, "W1AW", None, Some("FN31")),
                updated_grid(3, 3_000, 42, "W1AW", None, None, None),
            ],
            0,
        );
        let entry = &s.roster[0];
        assert_eq!(entry.grid, None);
        let grid_corrections: Vec<&Correction> = entry
            .corrections
            .iter()
            .filter(|c| c.field == CorrectionField::Grid)
            .collect();
        assert_eq!(grid_corrections.len(), 1);
        assert_eq!(text_of(grid_corrections[0].from.as_ref()), Some("FN31"));
        assert_eq!(grid_corrections[0].to, None);
    }

    #[test]
    fn a_historical_entry_with_no_grid_replays_with_grid_absent_and_no_grid_correction() {
        // Every event here is exactly the shape a log written before the grid
        // field carries: `grid: None` on both the add and the update, which is
        // what such a payload decodes to. The update changes ONLY `staying`, so
        // the ONLY correction that may derive is Staying — a fabricated
        // "Correcting grid: (was nothing)" is a replay-fidelity failure, and
        // `None != None` must stay false.
        let events = [
            started(1, 1_000),
            checkin(2, 2_500, 42, "W1AW"),
            updated(
                3,
                3_000,
                42,
                "W1AW",
                None,
                None,
                None,
                StayingStatus::StayingForComments,
            ),
        ];
        let s = replay(&events, 0);
        let entry = &s.roster[0];
        assert_eq!(entry.grid, None, "a historical entry has NO grid");
        let fields: Vec<CorrectionField> = entry.corrections.iter().map(|c| c.field).collect();
        assert_eq!(
            fields,
            vec![CorrectionField::Staying],
            "only the field that actually changed annotates"
        );
    }

    #[test]
    fn duplicate_check_in_id_at_advancing_seq_does_not_grow_roster() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                checkin(3, 3_000, 42, "W1AW"),
            ],
            0,
        );
        assert_eq!(s.roster.len(), 1);
        assert_eq!(s.last_seq, 3);
    }

    #[test]
    fn distinct_check_in_ids_preserve_seq_insertion_order() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                checkin(3, 3_000, 43, "N1CCK"),
            ],
            0,
        );
        assert_eq!(s.roster.len(), 2);
        assert_eq!(s.roster[0].check_in_id, Uuid::from_u128(42));
        assert_eq!(s.roster[1].check_in_id, Uuid::from_u128(43));
    }

    // CHARACTERIZATION / CONFINEMENT — this PASSES at
    // baseline and is not a red test. The fold's dedupe is entity-level and
    // keyed on `check_in_id` alone; no callsign-uniqueness constraint has ever
    // existed. Making duplicate check-ins VISIBLE in the console must never be
    // taken to imply making them SINGULAR here, because each roster slot owns
    // its own report/precedence/traffic/notes/worked state, and the ADIF export
    // emits one record per roster entry — collapsing two check-ins of one
    // station onto a single slot would silently drop a logged QSO. This test
    // fails loudly if anyone adds callsign-level dedupe to the add arm.
    #[test]
    fn a_second_check_in_of_one_callsign_is_an_independent_roster_slot() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                checkin(3, 3_000, 43, "W1AW"),
                updated(
                    4,
                    3_500,
                    43,
                    "W1AW",
                    Some("Hiram"),
                    None,
                    Some("59"),
                    StayingStatus::StayingForComments,
                ),
            ],
            0,
        );

        assert_eq!(s.roster.len(), 2, "the same callsign holds two slots");
        assert_eq!(s.roster[0].check_in_id, Uuid::from_u128(42));
        assert_eq!(s.roster[1].check_in_id, Uuid::from_u128(43));

        // Editing the second slot leaves the first contact wholly untouched.
        let first = &s.roster[0];
        assert_eq!(first.name, None);
        assert_eq!(first.signal_report, None);
        assert_eq!(first.staying, StayingStatus::InAndOut);
        assert_eq!(
            first.version, 1,
            "an edit to a sibling slot bumps no version"
        );
        assert!(first.corrections.is_empty());

        let second = &s.roster[1];
        assert_eq!(second.version, 2);
        assert_eq!(second.staying, StayingStatus::StayingForComments);
    }

    #[test]
    fn session_closed_sets_closed_lifecycle_and_instant() {
        let s = replay(&[started(1, 1_000), closed(2, 5_000)], 0);
        assert_eq!(s.lifecycle, SessionLifecycle::Closed);
        assert_eq!(s.closed_at, Some(5_000));
        assert_eq!(s.last_seq, 2);
    }

    #[test]
    fn non_advancing_seq_is_a_no_op_for_every_kind() {
        let base = fold(SessionState::default(), &started(5, 1_000));
        // seq == last_seq and seq < last_seq are both inert, for every one of
        // the four SessionEventBody kinds — not just FrequencyChanged/CheckinAdded.
        let same_freq = fold(base.clone(), &freq(5, 9_999, 1, 7_200_000));
        let lower_checkin = fold(base.clone(), &checkin(2, 9_999, 1, "W1AW"));
        let same_started = fold(base.clone(), &started(5, 9_999));
        let lower_closed = fold(base.clone(), &closed(3, 9_999));
        assert_eq!(same_freq, base);
        assert_eq!(lower_checkin, base);
        assert_eq!(same_started, base);
        assert_eq!(lower_closed, base);
    }

    #[test]
    fn seq_zero_collides_with_the_no_events_applied_sentinel_and_is_dropped() {
        // Pins the documented seq==0/last_seq==0 overlap (fold.rs module docs):
        // a hypothetical FIRST event carrying seq == 0 is indistinguishable
        // from "nothing applied yet" and is silently absorbed as a no-op. This
        // is a GIVEN contract violation by the caller (seq is 1-indexed,
        // SessionEvent::seq doc), not something fold detects or rejects.
        let s = fold(SessionState::default(), &started(0, 1_000));
        assert_eq!(s, SessionState::default());
        assert_eq!(s.last_seq, 0);
        assert_eq!(s.lifecycle, SessionLifecycle::Scheduled);
    }

    #[test]
    fn fold_is_total_on_illegal_orderings_no_panic() {
        // close-before-start, then a start at a later seq: fold projects, never rejects.
        let s = replay(&[closed(1, 500), started(2, 1_000)], 0);
        assert_eq!(s.closed_at, Some(500));
        assert_eq!(s.lifecycle, SessionLifecycle::Live);
        assert_eq!(s.last_seq, 2);
        // a second start is folded (last-write-wins), not rejected.
        let s2 = replay(&[started(1, 1_000), started(2, 2_000)], 0);
        assert_eq!(s2.started_at, Some(2_000));
    }

    // --- Worked-station cursor + notes -----------------------------

    #[test]
    fn checkin_added_projects_source_onto_the_roster_defaulting_to_staff() {
        // `source` folds onto the roster entry. A staff-sourced add
        // (the historical/default shape) folds to Staff; a self-sourced add folds
        // to SelfService. This is the ONLY producer of a self entry.
        let staff = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        assert_eq!(staff.roster[0].source, CheckInSource::Staff);

        let self_added = replay(&[started(1, 1_000), checkin_self(2, 2_500, 43, "N1CCK")], 0);
        assert_eq!(self_added.roster[0].source, CheckInSource::SelfService);
    }

    #[test]
    fn checkin_added_defaults_worked_false_and_notes_none() {
        let s = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        assert!(!s.roster[0].worked());
        assert_eq!(s.roster[0].notes, None);
        // No station is being worked before any cursor move.
        assert_eq!(s.working_check_in_id, None);
        assert_eq!(s.net_note, None);
    }

    #[test]
    fn station_worked_set_some_moves_the_cursor_to_an_on_roster_entry() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                worked_set(4, 3_000, Some(42)),
            ],
            0,
        );
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(42)));
        // The currently-working entry is NOT itself marked worked, because the
        // cursor render takes precedence; nobody has been left yet.
        assert!(!s.roster.iter().any(|e| e.worked()));
    }

    #[test]
    fn moving_the_cursor_marks_the_prior_working_entry_worked() {
        // Work A, then move to B: A is now completed (worked=true), B holds the
        // cursor and is not itself worked.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                worked_set(4, 3_000, Some(42)),
                worked_set(5, 3_100, Some(43)),
            ],
            0,
        );
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(43)));
        let a = s
            .roster
            .iter()
            .find(|e| e.check_in_id == Uuid::from_u128(42))
            .unwrap();
        let b = s
            .roster
            .iter()
            .find(|e| e.check_in_id == Uuid::from_u128(43))
            .unwrap();
        assert!(a.worked(), "the left-behind entry is marked worked");
        assert!(
            !b.worked(),
            "the currently-working entry is not marked worked"
        );
    }

    #[test]
    fn station_worked_set_none_clears_the_cursor_and_marks_prior_worked() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                worked_set(3, 3_000, Some(42)),
                worked_set(4, 3_100, None),
            ],
            0,
        );
        assert_eq!(s.working_check_in_id, None);
        assert!(s.roster[0].worked(), "completing a station marks it worked");
    }

    fn with_outcome(mut state: SessionState, id: u128, outcome: StationOutcome) -> SessionState {
        state
            .roster
            .iter_mut()
            .find(|e| e.check_in_id == Uuid::from_u128(id))
            .expect("the entry is on the roster")
            .outcome = Some(outcome);
        state
    }

    fn outcome_of(state: &SessionState, id: u128) -> Option<StationOutcome> {
        state
            .roster
            .iter()
            .find(|e| e.check_in_id == Uuid::from_u128(id))
            .expect("the entry is on the roster")
            .outcome
    }

    #[test]
    fn a_worked_set_moving_off_a_no_answer_entry_overwrites_it_with_worked() {
        let base = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_000, 42, "W1AW"),
                checkin(3, 2_100, 43, "K1ABC"),
                worked_set(4, 3_000, Some(42)),
            ],
            0,
        );
        let base = with_outcome(base, 42, StationOutcome::NoAnswer { attempts: 1 });
        let s = fold(base, &worked_set(5, 3_100, Some(43)));
        assert_eq!(outcome_of(&s, 42), Some(StationOutcome::Worked));
        assert_eq!(outcome_of(&s, 43), None);
    }

    #[test]
    fn a_worked_set_clearing_off_a_no_answer_entry_overwrites_it_with_worked() {
        let base = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_000, 42, "W1AW"),
                worked_set(3, 3_000, Some(42)),
            ],
            0,
        );
        let base = with_outcome(base, 42, StationOutcome::NoAnswer { attempts: 2 });
        let s = fold(base, &worked_set(4, 3_100, None));
        assert_eq!(outcome_of(&s, 42), Some(StationOutcome::Worked));
        assert_eq!(s.working_check_in_id, None);
    }

    #[test]
    fn a_worked_set_moving_onto_a_no_answer_entry_leaves_its_outcome() {
        let base = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_000, 42, "W1AW"),
                checkin(3, 2_100, 43, "K1ABC"),
                worked_set(4, 3_000, Some(42)),
            ],
            0,
        );
        let base = with_outcome(base, 43, StationOutcome::NoAnswer { attempts: 2 });
        let s = fold(base, &worked_set(5, 3_100, Some(43)));
        assert_eq!(
            outcome_of(&s, 43),
            Some(StationOutcome::NoAnswer { attempts: 2 })
        );
        assert_eq!(outcome_of(&s, 42), Some(StationOutcome::Worked));
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(43)));
    }

    fn outcome_set(seq: u64, at: u64, id: u128, outcome: Option<StationOutcome>) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: None,
            at,
            body: SessionEventBody::StationOutcomeSet {
                check_in_id: Uuid::from_u128(id),
                outcome,
            },
        }
    }

    fn cursor_moved(seq: u64, at: u64, id: Option<u128>) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: None,
            at,
            body: SessionEventBody::CursorMoved {
                check_in_id: id.map(Uuid::from_u128),
            },
        }
    }

    fn two_on_the_roster() -> Vec<SessionEvent> {
        vec![
            started(1, 1_000),
            checkin(2, 2_000, 42, "W1AW"),
            checkin(3, 2_100, 43, "K1ABC"),
        ]
    }

    #[test]
    fn station_outcome_set_stores_the_outcome_it_carries_whatever_was_there() {
        let no_answer = |attempts| Some(StationOutcome::NoAnswer { attempts });
        for (before, after) in [
            (None, Some(StationOutcome::Worked)),
            (Some(StationOutcome::Worked), no_answer(1)),
            (no_answer(3), no_answer(1)),
            (no_answer(1), no_answer(2)),
            (Some(StationOutcome::Worked), None),
            (no_answer(2), None),
        ] {
            let mut log = two_on_the_roster();
            if let Some(before) = before {
                log.push(outcome_set(4, 3_000, 42, Some(before)));
            }
            log.push(outcome_set(5, 3_100, 42, after));
            let s = replay(&log, 0);
            assert_eq!(outcome_of(&s, 42), after, "from {before:?}");
            assert_eq!(outcome_of(&s, 43), None, "only the named entry changes");
        }
    }

    #[test]
    fn station_outcome_set_moves_no_cursor_reorders_nothing_and_bumps_no_version() {
        let mut log = two_on_the_roster();
        log.push(worked_set(4, 3_000, Some(43)));
        let before = replay(&log, 0);
        let after = fold(
            before.clone(),
            &outcome_set(5, 3_100, 42, Some(StationOutcome::NoAnswer { attempts: 1 })),
        );
        assert_eq!(after.working_check_in_id, before.working_check_in_id);
        let ids = |s: &SessionState| s.roster.iter().map(|e| e.check_in_id).collect::<Vec<_>>();
        assert_eq!(ids(&after), ids(&before));
        for (a, b) in after.roster.iter().zip(&before.roster) {
            assert_eq!(a.version, b.version);
            assert_eq!(a.corrections, b.corrections);
        }
    }

    #[test]
    fn station_outcome_set_on_an_off_roster_id_changes_nothing_but_last_seq() {
        let before = replay(&two_on_the_roster(), 0);
        let after = fold(
            before.clone(),
            &outcome_set(4, 3_000, 999, Some(StationOutcome::Worked)),
        );
        assert_eq!(
            SessionState {
                last_seq: before.last_seq,
                ..after.clone()
            },
            before
        );
        assert_eq!(after.last_seq, 4);
    }

    #[test]
    fn cursor_moved_moves_the_cursor_and_marks_neither_end() {
        let mut log = two_on_the_roster();
        log.push(cursor_moved(4, 3_000, Some(42)));
        log.push(cursor_moved(5, 3_100, Some(43)));
        let s = replay(&log, 0);
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(43)));
        assert_eq!(
            outcome_of(&s, 42),
            None,
            "the entry the cursor left is unmarked"
        );
        assert_eq!(outcome_of(&s, 43), None);
    }

    #[test]
    fn cursor_moved_to_null_clears_the_cursor_and_marks_nothing() {
        let mut log = two_on_the_roster();
        log.push(cursor_moved(4, 3_000, Some(43)));
        log.push(cursor_moved(5, 3_100, None));
        let s = replay(&log, 0);
        assert_eq!(s.working_check_in_id, None);
        assert_eq!(outcome_of(&s, 43), None);
    }

    #[test]
    fn cursor_moved_leaves_a_left_entrys_outcome_as_it_was() {
        let mut log = two_on_the_roster();
        log.push(cursor_moved(4, 3_000, Some(42)));
        log.push(outcome_set(
            5,
            3_100,
            42,
            Some(StationOutcome::NoAnswer { attempts: 1 }),
        ));
        log.push(cursor_moved(6, 3_200, Some(43)));
        let s = replay(&log, 0);
        assert_eq!(
            outcome_of(&s, 42),
            Some(StationOutcome::NoAnswer { attempts: 1 })
        );
    }

    #[test]
    fn cursor_moved_to_the_current_cursor_moves_only_the_roll_seq() {
        let mut log = two_on_the_roster();
        log.push(cursor_moved(4, 3_000, Some(42)));
        let before = replay(&log, 0);
        let after = fold(before.clone(), &cursor_moved(5, 3_100, Some(42)));
        // The write applied, so the stale-check token moves even though the
        // cursor did not: someone acted on the roll call.
        assert_eq!(after.roll_seq, 5);
        assert_eq!(
            SessionState {
                last_seq: before.last_seq,
                roll_seq: before.roll_seq,
                ..after
            },
            before
        );
    }

    #[test]
    fn cursor_moved_to_an_off_roster_id_leaves_the_cursor() {
        let mut log = two_on_the_roster();
        log.push(cursor_moved(4, 3_000, Some(42)));
        log.push(cursor_moved(5, 3_100, Some(999)));
        let s = replay(&log, 0);
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(42)));
    }

    #[test]
    fn cursor_moved_to_a_removed_entry_is_ignored() {
        let mut log = two_on_the_roster();
        log.push(cursor_moved(4, 3_000, Some(42)));
        log.push(removed(5, 3_100, 43));
        log.push(cursor_moved(6, 3_200, Some(43)));
        let s = replay(&log, 0);
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(42)));
    }

    #[test]
    fn the_roll_call_kinds_fold_on_a_closed_session_like_every_other_arm() {
        // The fold carries no legality; refusing these after close is the
        // command side's job, as it is for every other kind.
        let mut log = two_on_the_roster();
        log.push(outcome_set(
            4,
            3_000,
            42,
            Some(StationOutcome::NoAnswer { attempts: 1 }),
        ));
        log.push(closed(5, 4_000));
        let at_close = replay(&log, 0);
        assert_eq!(
            outcome_of(&at_close, 42),
            Some(StationOutcome::NoAnswer { attempts: 1 }),
            "closing leaves every outcome alone"
        );
        log.push(outcome_set(6, 4_100, 43, Some(StationOutcome::Worked)));
        log.push(cursor_moved(7, 4_200, Some(42)));
        let s = replay(&log, 0);
        assert_eq!(s.lifecycle, SessionLifecycle::Closed);
        assert_eq!(outcome_of(&s, 43), Some(StationOutcome::Worked));
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(42)));
    }

    #[test]
    fn session_closed_clears_a_lingering_working_cursor() {
        // Review finding: a closed session accepts no further
        // `station.worked-set` events, so a station left "currently working"
        // at the moment of close would otherwise linger as the cursor
        // forever — the same phantom-target concern `CheckinRemoved` already
        // guards against, now also guarded on `session.closed`.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                worked_set(3, 3_000, Some(42)),
                closed(4, 4_000),
            ],
            0,
        );
        assert_eq!(s.working_check_in_id, None);
        assert_eq!(s.lifecycle, SessionLifecycle::Closed);
    }

    #[test]
    fn station_worked_set_to_an_off_roster_id_is_a_total_no_op_for_the_cursor() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                worked_set(3, 3_000, Some(42)),
                // 999 is not on the roster: the cursor is unchanged, no entry
                // is newly marked worked.
                worked_set(4, 3_100, Some(999)),
            ],
            0,
        );
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(42)));
        assert!(
            !s.roster[0].worked(),
            "the still-working entry stays un-worked"
        );
        // The event still advanced the cursor (seq), it was just inert on state.
        assert_eq!(s.last_seq, 4);
    }

    #[test]
    fn the_worked_set_fold_arm_leaves_a_sunk_entry_where_it_was() {
        // The pinned test
        // below works B then A on a TWO-station roster — where "sink the entry
        // the cursor left" happens to be a no-op, because the entry it leaves is
        // already last. Measured: mutating the arm to sink left that test green.
        // Three stations worked front-to-back is the smallest fixture that can
        // tell "the arm moved nothing" apart from "the arm sank something".
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                checkin(4, 2_300, 44, "K1XYZ"),
                worked_set(5, 3_000, Some(42)),
                worked_set(6, 3_100, Some(43)),
                worked_set(7, 3_200, Some(44)),
            ],
            0,
        );
        let ids: Vec<_> = s.roster.iter().map(|e| e.check_in_id).collect();
        assert_eq!(
            ids,
            vec![
                Uuid::from_u128(42),
                Uuid::from_u128(43),
                Uuid::from_u128(44)
            ],
            "the fold arm moves a pointer; any sinking is the view's"
        );
        assert!(s.roster[0].worked() && s.roster[1].worked());
        assert!(
            !s.roster[2].worked(),
            "in the FIRST round the working entry has not yet been left behind, \
             so it is not yet worked — NOT a general invariant: a cursor move \
             never clears an outcome, so a re-worked station holds the cursor \
             while `worked` is true, and `partition_worked_last` exempts it there"
        );
    }

    #[test]
    fn station_worked_set_does_not_reorder_bump_version_or_derive_corrections() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                worked_set(4, 3_000, Some(43)),
                worked_set(5, 3_100, Some(42)),
            ],
            0,
        );
        // Roster ORDER is unchanged BY THE FOLD — a cursor move is a POINTER
        // move, not a permutation: this log carries no `roster.reordered`, and
        // the fold derives none. Under worked-sink the sink is `roster_view`'s,
        // never the base order's.
        let ids: Vec<_> = s.roster.iter().map(|e| e.check_in_id).collect();
        assert_eq!(ids, vec![Uuid::from_u128(42), Uuid::from_u128(43)]);
        for entry in &s.roster {
            assert_eq!(entry.version, 1, "no version bump on a cursor move");
            assert!(
                entry.corrections.is_empty(),
                "no corrections on a cursor move"
            );
        }
    }

    #[test]
    fn non_advancing_station_worked_set_is_inert() {
        let base = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                worked_set(3, 3_000, Some(42)),
            ],
            0,
        );
        // seq <= last_seq: a stale cursor move is absorbed as a no-op.
        let stale = fold(base.clone(), &worked_set(3, 9_999, None));
        assert_eq!(stale, base);
    }

    #[test]
    fn removing_the_working_entry_clears_the_cursor() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                worked_set(4, 3_000, Some(42)),
                removed(5, 4_000, 42),
            ],
            0,
        );
        assert_eq!(
            s.working_check_in_id, None,
            "a removed working entry clears the cursor"
        );
        assert_eq!(s.roster.len(), 1);
    }

    #[test]
    fn removing_a_non_working_entry_leaves_the_cursor_intact() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                worked_set(4, 3_000, Some(42)),
                removed(5, 4_000, 43),
            ],
            0,
        );
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(42)));
    }

    #[test]
    fn checkin_updated_replaces_notes_and_derives_no_correction_for_it() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                updated_notes(3, 3_000, 42, "W1AW", Some("handling one piece of traffic")),
            ],
            0,
        );
        let entry = &s.roster[0];
        assert_eq!(
            entry.notes.as_ref().map(|n| n.as_str()),
            Some("handling one piece of traffic")
        );
        // Notes are running commentary, NOT a corrected mis-entry — no Correction
        // is ever derived for the notes field.
        assert!(
            !entry
                .corrections
                .iter()
                .any(|c| c.field.as_str() == "notes")
        );
        // The edit still bumps version like any applied checkin.updated.
        assert_eq!(entry.version, 2);
    }

    #[test]
    fn checkin_updated_folds_the_public_note_beside_the_staff_note_independently() {
        // The two notes are separate fields with separate
        // audiences: setting one must never move the other. `notes` keeps meaning
        // the STAFF note — the persisted key was deliberately NOT renamed, so
        // every historical event still decodes its note into the private field.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                updated_both_notes(
                    3,
                    3_000,
                    42,
                    "W1AW",
                    Some("STAFF: sounded rough"),
                    Some("PUBLIC: relaying for W1BBB"),
                ),
            ],
            0,
        );
        let entry = &s.roster[0];
        assert_eq!(
            entry.notes.as_ref().map(|n| n.as_str()),
            Some("STAFF: sounded rough")
        );
        assert_eq!(
            entry.public_note.as_ref().map(|n| n.as_str()),
            Some("PUBLIC: relaying for W1BBB")
        );
    }

    #[test]
    fn a_historical_update_with_no_public_note_folds_it_to_none_and_keeps_the_staff_note() {
        // The migration outcome, by CONSTRUCTION. A log
        // written before the split carries no public-note key at all, so on the
        // first replay afterwards every existing note is in the STAFF field,
        // character for character, and the public note is empty. No migration
        // file, no backfill, no UPDATE against the append-only log.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                updated_notes(3, 3_000, 42, "W1AW", Some("written months ago")),
            ],
            0,
        );
        let entry = &s.roster[0];
        assert_eq!(
            entry.notes.as_ref().map(|n| n.as_str()),
            Some("written months ago"),
            "the historical note is the STAFF note, unchanged"
        );
        assert!(
            entry.public_note.is_none(),
            "nothing already written was retroactively published"
        );
    }

    #[test]
    fn checkin_added_defaults_the_public_note_to_none() {
        // The public note is edit-only, exactly as the staff note is.
        let s = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        assert!(s.roster[0].public_note.is_none());
    }

    #[test]
    fn checkin_updated_derives_no_correction_for_the_public_note() {
        // The public note inherits the staff note's rule
        // exactly — running commentary, not a corrected mis-entry — so the
        // `CorrectionField` vocabulary gains no member.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                updated_both_notes(3, 3_000, 42, "W1AW", None, Some("first")),
                updated_both_notes(4, 4_000, 42, "W1AW", None, Some("second")),
            ],
            0,
        );
        let entry = &s.roster[0];
        assert_eq!(
            entry.public_note.as_ref().map(|n| n.as_str()),
            Some("second"),
            "REPLACE, last-write-wins"
        );
        assert!(
            entry.corrections.is_empty(),
            "a public-note edit derives no correction at all: {:?}",
            entry.corrections
        );
        assert_eq!(entry.version, 3, "it still bumps the CAS version");
    }

    #[test]
    fn checkin_updated_still_derives_the_other_corrections_alongside_a_note() {
        // A single edit that changes callsign AND sets a note derives exactly the
        // callsign correction — never a notes one.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_500, 42, "W1AW"),
                SessionEvent {
                    seq: 3,
                    actor_id: Some(Uuid::from_u128(300)),
                    at: 3_000,
                    body: SessionEventBody::CheckinUpdated {
                        check_in_id: Uuid::from_u128(42),
                        callsign: callsign("W1AX"),
                        name: None,
                        location: None,
                        grid: None,
                        signal_report: None,
                        staying: StayingStatus::InAndOut,
                        precedence: Precedence::Routine,
                        traffic: None,
                        notes: crate::check_in::parse_note("late check-in").expect("valid"),
                        public_note: None,
                        via: None,
                        relayed_by: None,
                    },
                },
            ],
            0,
        );
        let corr = &s.roster[0].corrections;
        assert_eq!(corr.len(), 1);
        assert_eq!(corr[0].field, CorrectionField::Callsign);
    }

    #[test]
    fn session_note_set_sets_and_clears_the_net_note() {
        let s = replay(
            &[
                started(1, 1_000),
                note_set(2, 2_000, Some("Weekly traffic net, all welcome")),
            ],
            0,
        );
        assert_eq!(
            s.net_note.as_ref().map(|n| n.as_str()),
            Some("Weekly traffic net, all welcome")
        );
        // Setting again REPLACES (last-write-wins); None clears.
        let s2 = fold(s.clone(), &note_set(3, 3_000, Some("Net closing in 5")));
        assert_eq!(
            s2.net_note.as_ref().map(|n| n.as_str()),
            Some("Net closing in 5")
        );
        let s3 = fold(s2, &note_set(4, 4_000, None));
        assert_eq!(s3.net_note, None);
    }

    #[test]
    fn rounds_are_repeatable_without_losing_prior_notes_or_traffic() {
        // A multi-pass round. Work A→B→C, capturing a per-station note and
        // traffic on A, then a SECOND round re-works A. A's note/traffic from
        // round 1 survive untouched, and A re-holds the cursor while STAYING
        // `worked` — no cursor move ever clears an outcome. The
        // assertion below pins that, because this comment once claimed the
        // opposite of the one forty-four lines beneath it.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_100, 42, "W1AW"),
                checkin(3, 2_200, 43, "N1CCK"),
                checkin(4, 2_300, 44, "K1XYZ"),
                // Round 1: work A, then a single edit setting A's note +
                // precedence + traffic together (the modal sends the full field
                // set at once), then move to B, then C.
                worked_set(5, 3_000, Some(42)),
                SessionEvent {
                    seq: 6,
                    actor_id: Some(Uuid::from_u128(300)),
                    at: 3_050,
                    body: SessionEventBody::CheckinUpdated {
                        check_in_id: Uuid::from_u128(42),
                        callsign: callsign("W1AW"),
                        name: None,
                        location: None,
                        grid: None,
                        signal_report: None,
                        staying: StayingStatus::InAndOut,
                        precedence: Precedence::Priority,
                        traffic: crate::check_in::parse_traffic_count(Some(2)).expect("valid"),
                        notes: crate::check_in::parse_note("passing NTS traffic").expect("valid"),
                        public_note: None,
                        via: None,
                        relayed_by: None,
                    },
                },
                worked_set(7, 3_100, Some(43)),
                worked_set(8, 3_200, Some(44)),
                // Round 2: revisit A.
                worked_set(9, 4_000, Some(42)),
            ],
            0,
        );
        let a = s
            .roster
            .iter()
            .find(|e| e.check_in_id == Uuid::from_u128(42))
            .unwrap();
        // A holds the cursor again in round 2, so it RENDERS as the working
        // station (working takes visual precedence over the worked-dim).
        // A was left behind in round 1, so its outcome stays `Worked` and the
        // derived read stays true; the render precedence — not a fold-side
        // reset — is what shows the cursor rather than the dim.
        assert_eq!(s.working_check_in_id, Some(Uuid::from_u128(42)));
        assert!(
            a.worked(),
            "re-working A must not clear the outcome \
             round 1 set. `partition_worked_last` exempts the cursor from the \
             sink instead; a fold-side reset would change what replay MEANS."
        );
        // Round-1 note + traffic are untouched by any later cursor move.
        assert_eq!(
            a.notes.as_ref().map(|n| n.as_str()),
            Some("passing NTS traffic")
        );
        assert_eq!(a.precedence, Precedence::Priority);
        assert_eq!(a.traffic.map(|t| t.get()), Some(2));
        // B and C were left behind, so both are worked.
        let b = s
            .roster
            .iter()
            .find(|e| e.check_in_id == Uuid::from_u128(43))
            .unwrap();
        let c = s
            .roster
            .iter()
            .find(|e| e.check_in_id == Uuid::from_u128(44))
            .unwrap();
        assert!(b.worked() && c.worked());
    }

    // --- Control-status axis (stall / resume / handoff) -----------

    fn stalled(seq: u64, at: u64) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: None,
            at,
            body: SessionEventBody::NcsStalled,
        }
    }

    fn resumed(seq: u64, at: u64) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: None,
            at,
            body: SessionEventBody::NcsResumed,
        }
    }

    fn handed_off(seq: u64, at: u64, new_ncs: u128) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::ControlHandedOff {
                new_ncs_callsign: None,
                new_ncs_account_id: Uuid::from_u128(new_ncs),
            },
        }
    }

    fn control_event(seq: u64, body: SessionEventBody) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(100)),
            at: 1_000 * seq,
            body,
        }
    }

    #[test]
    fn the_start_and_each_hand_off_set_the_stored_ncs_callsign_and_the_close_keeps_it() {
        let log = [
            control_event(
                1,
                SessionEventBody::SessionStarted {
                    definition_id: Uuid::from_u128(7),
                    definition_version: 3,
                    ncs_callsign: Some(callsign("W1AW")),
                },
            ),
            control_event(
                2,
                SessionEventBody::ControlHandedOff {
                    new_ncs_account_id: Uuid::from_u128(555),
                    new_ncs_callsign: Some(callsign("K0NEW")),
                },
            ),
            control_event(3, SessionEventBody::SessionClosed),
        ];
        assert_eq!(
            replay(&log[..1], 0).active_ncs_callsign,
            Some(callsign("W1AW"))
        );
        let closed = replay(&log, 0);
        assert_eq!(closed.active_ncs_callsign, Some(callsign("K0NEW")));
        assert_eq!(closed.active_ncs_account_id, Some(Uuid::from_u128(555)));
    }

    #[test]
    fn a_hand_off_that_stored_no_callsign_names_nobody_not_the_previous_ncs() {
        let log = [
            control_event(
                1,
                SessionEventBody::SessionStarted {
                    definition_id: Uuid::from_u128(7),
                    definition_version: 3,
                    ncs_callsign: Some(callsign("W1AW")),
                },
            ),
            control_event(
                2,
                SessionEventBody::ControlHandedOff {
                    new_ncs_account_id: Uuid::from_u128(555),
                    new_ncs_callsign: None,
                },
            ),
        ];
        let state = replay(&log, 0);
        assert_eq!(state.active_ncs_callsign, None);
        assert_eq!(state.active_ncs_account_id, Some(Uuid::from_u128(555)));
    }

    #[test]
    fn a_fresh_session_defaults_to_active_with_no_active_ncs() {
        // The two-axis default: an unstarted session is Scheduled AND Active with
        // no active NCS and no stall instant.
        let s = SessionState::default();
        assert_eq!(s.control_state, ControlState::Active);
        assert_eq!(s.active_ncs_account_id, None);
        assert_eq!(s.stalled_at, None);
    }

    #[test]
    fn session_started_sets_the_starter_as_the_initial_active_ncs() {
        // Session.started sets active_ncs = the starter (the
        // envelope's actor_id), control_state Active.
        let s = fold(SessionState::default(), &started(1, 1_000));
        assert_eq!(s.active_ncs_account_id, Some(Uuid::from_u128(100)));
        assert_eq!(s.control_state, ControlState::Active);
        assert_eq!(s.stalled_at, None);
        // The lifecycle axis is unaffected by the new control fields.
        assert_eq!(s.lifecycle, SessionLifecycle::Live);
    }

    #[test]
    fn ncs_stalled_moves_control_to_stalled_and_stamps_the_stall_instant() {
        // The lifecycle stays Live — the two axes are independent.
        let s = replay(&[started(1, 1_000), stalled(2, 90_000)], 0);
        assert_eq!(s.control_state, ControlState::Stalled);
        assert_eq!(s.stalled_at, Some(90_000));
        assert_eq!(s.lifecycle, SessionLifecycle::Live);
        // The active NCS is unchanged by a stall — nobody took control.
        assert_eq!(s.active_ncs_account_id, Some(Uuid::from_u128(100)));
    }

    #[test]
    fn ncs_resumed_returns_to_active_under_the_same_ncs_and_clears_the_stall_instant() {
        let s = replay(
            &[started(1, 1_000), stalled(2, 90_000), resumed(3, 120_000)],
            0,
        );
        assert_eq!(s.control_state, ControlState::Active);
        assert_eq!(s.stalled_at, None);
        // Resume keeps the ORIGINAL active NCS.
        assert_eq!(s.active_ncs_account_id, Some(Uuid::from_u128(100)));
    }

    #[test]
    fn session_started_after_a_stall_returns_control_to_active() {
        // No command writes this order, but the fold projects any.
        let stalled_first = fold(SessionState::default(), &stalled(1, 90_000));
        assert_eq!(stalled_first.control_state, ControlState::Stalled);
        assert_eq!(stalled_first.stalled_at, Some(90_000));
        let s = fold(stalled_first, &started(2, 91_000));
        assert_eq!(s.control_state, ControlState::Active);
        assert_eq!(s.stalled_at, None);
    }

    #[test]
    fn control_handed_off_moves_the_active_ncs_and_returns_to_active() {
        // A claim from a stalled session: the claimer becomes active NCS and the
        // net resumes under them.
        let s = replay(
            &[
                started(1, 1_000),
                stalled(2, 90_000),
                handed_off(3, 100_000, 555),
            ],
            0,
        );
        assert_eq!(s.active_ncs_account_id, Some(Uuid::from_u128(555)));
        assert_eq!(s.control_state, ControlState::Active);
        assert_eq!(s.stalled_at, None);
    }

    #[test]
    fn voluntary_handoff_on_a_healthy_session_stays_active_and_moves_control() {
        // A handoff with no intervening stall (voluntary path): control_state
        // is Active before and after; only the active NCS moves.
        let s = replay(&[started(1, 1_000), handed_off(2, 2_000, 555)], 0);
        assert_eq!(s.control_state, ControlState::Active);
        assert_eq!(s.active_ncs_account_id, Some(Uuid::from_u128(555)));
        assert_eq!(s.stalled_at, None);
    }

    #[test]
    fn closing_a_stalled_session_resets_the_control_axis_to_inert_defaults() {
        // Auto-close from a stall: SessionClosed resets control_state/stalled_at
        // so a closed net never renders net-paused.
        let s = replay(
            &[started(1, 1_000), stalled(2, 90_000), closed(3, 900_000)],
            0,
        );
        assert_eq!(s.lifecycle, SessionLifecycle::Closed);
        assert_eq!(s.control_state, ControlState::Active);
        assert_eq!(s.stalled_at, None);
    }

    #[test]
    fn non_advancing_seq_is_inert_for_the_control_kinds() {
        let base = replay(&[started(1, 1_000), stalled(2, 90_000)], 0);
        // seq <= last_seq: each control kind is absorbed as a no-op.
        let stale_resume = fold(base.clone(), &resumed(2, 9_999));
        let stale_handoff = fold(base.clone(), &handed_off(1, 9_999, 555));
        assert_eq!(stale_resume, base);
        assert_eq!(stale_handoff, base);
    }

    #[test]
    fn control_state_wire_tokens_are_lowercase_kebab() {
        assert_eq!(ControlState::Active.as_str(), "active");
        assert_eq!(ControlState::Stalled.as_str(), "stalled");
    }

    #[test]
    fn replay_since_folds_only_the_tail() {
        let log = [
            started(1, 1_000),
            checkin(2, 2_500, 42, "W1AW"),
            checkin(3, 3_000, 43, "N1CCK"),
        ];
        let tail = replay(&log, 1);
        // Only seq > 1 applied: two check-ins, but no start ⇒ still Scheduled.
        assert_eq!(tail.lifecycle, SessionLifecycle::Scheduled);
        assert_eq!(tail.roster.len(), 2);
        assert_eq!(tail.last_seq, 3);
    }

    // --- `via` through the fold ---------------------------------

    fn via_connection(n: u128) -> Via {
        Via::Connection(Uuid::from_u128(n))
    }

    fn edited_via(seq: u64, at: u64, id: u128, call: &str, via: Option<Via>) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at,
            body: SessionEventBody::CheckinUpdated {
                check_in_id: Uuid::from_u128(id),
                callsign: callsign(call),
                name: None,
                location: None,
                grid: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                precedence: Precedence::Routine,
                traffic: None,
                notes: None,
                public_note: None,
                via,
                relayed_by: None,
            },
        }
    }

    fn checkin_via(seq: u64, at: u64, id: u128, call: &str, via: Option<Via>) -> SessionEvent {
        let mut event = checkin(seq, at, id, call);
        if let SessionEventBody::CheckinAdded {
            check_in_id,
            callsign,
            signal_report,
            staying,
            name,
            location,
            grid,
            source,
            client_event_id,
            ..
        } = event.body
        {
            event.body = SessionEventBody::CheckinAdded {
                check_in_id,
                callsign,
                client_event_id,
                signal_report,
                staying,
                name,
                location,
                grid,
                source,
                via,
                relayed_by: None,
                added_by_callsign: None,
            };
        }
        event
    }

    #[test]
    fn a_checkin_added_carrying_a_via_projects_it_onto_the_roster_entry() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin_via(2, 2_500, 42, "W1AW", Some(via_connection(7))),
            ],
            0,
        );
        assert_eq!(s.roster[0].via, Some(via_connection(7)));
    }

    #[test]
    fn a_checkin_added_without_a_via_key_folds_to_not_recorded() {
        let s = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        assert_eq!(
            s.roster[0].via, None,
            "`None` means nobody recorded it — never `arrived on the export connection`"
        );
    }

    // --- The connection set AS AT a check-in's seq ---------------

    /// An HF snapshot connection with the id the `freq` fixture moves.
    fn wire(n: u128, planned_hz: i64) -> NetConnectionWire {
        NetConnectionWire {
            id: connection(n),
            position: 0,
            kind: "hf".to_owned(),
            planned_frequency_hz: Some(planned_hz),
            band: Some("20m".to_owned()),
            mode: Some("ssb".to_owned()),
            repeater_offset_hz: None,
            tone_mode: None,
            tone_value: None,
            node: None,
            reflector: None,
            network: None,
            talkgroup: None,
            label: None,
            detail: None,
        }
    }

    fn planned_hz(connections: &[NetConnectionWire], n: u128) -> Option<i64> {
        connections
            .iter()
            .find(|c| c.id == connection(n))
            .and_then(|c| c.planned_frequency_hz)
    }

    #[test]
    fn checkin_added_records_the_seq_it_arrived_at_on_the_roster_entry() {
        let s = replay(&[started(1, 1_000), checkin(7, 2_500, 42, "W1AW")], 0);
        assert_eq!(s.roster[0].added_seq, 7);
    }

    #[test]
    fn frequency_moves_are_kept_in_seq_order_beside_the_last_write_wins_map() {
        let s = replay(
            &[
                started(1, 1_000),
                freq(2, 2_000, 1, 7_200_000),
                freq(3, 3_000, 2, 14_300_000),
                freq(4, 4_000, 1, 7_250_000),
            ],
            0,
        );
        assert_eq!(
            s.frequency_moves,
            vec![
                FrequencyMove {
                    seq: 2,
                    connection_id: connection(1),
                    operating_frequency_hz: 7_200_000
                },
                FrequencyMove {
                    seq: 3,
                    connection_id: connection(2),
                    operating_frequency_hz: 14_300_000
                },
                FrequencyMove {
                    seq: 4,
                    connection_id: connection(1),
                    operating_frequency_hz: 7_250_000
                },
            ]
        );
        // The map still answers "now"; the run is not a replacement for it.
        assert_eq!(
            s.connection_frequencies.get(&connection(1)),
            Some(&7_250_000)
        );
    }

    #[test]
    fn a_non_advancing_frequency_changed_does_not_join_the_run() {
        let s = replay(
            &[
                started(1, 1_000),
                freq(2, 2_000, 1, 7_200_000),
                freq(2, 2_000, 1, 7_999_999),
            ],
            0,
        );
        assert_eq!(s.frequency_moves.len(), 1);
    }

    #[test]
    fn connections_at_reports_the_planned_frequency_before_a_move_and_the_moved_to_one_after() {
        // The shape: a station checks in at seq 2, the net QSYs at seq
        // 3, a second station checks in at seq 4.
        let s = replay(
            &[
                started(1, 1_000),
                checkin(2, 2_000, 1, "W1AW"),
                freq(3, 3_000, 1, 14_250_000),
                checkin(4, 4_000, 2, "W1ABC"),
            ],
            0,
        );
        let snapshot = [wire(1, 14_230_000)];
        let before = s.connections_at(s.roster[0].added_seq, &snapshot);
        let after = s.connections_at(s.roster[1].added_seq, &snapshot);
        assert_eq!(planned_hz(&before, 1), Some(14_230_000));
        assert_eq!(planned_hz(&after, 1), Some(14_250_000));
    }

    #[test]
    fn connections_at_applies_last_write_wins_up_to_and_including_the_seq() {
        let s = replay(
            &[
                started(1, 1_000),
                freq(2, 2_000, 1, 14_240_000),
                freq(3, 3_000, 1, 14_250_000),
                freq(5, 5_000, 1, 14_260_000),
            ],
            0,
        );
        let snapshot = [wire(1, 14_230_000)];
        assert_eq!(
            planned_hz(&s.connections_at(1, &snapshot), 1),
            Some(14_230_000)
        );
        // Inclusive: a move AT the seq asked for has already happened.
        assert_eq!(
            planned_hz(&s.connections_at(2, &snapshot), 1),
            Some(14_240_000)
        );
        assert_eq!(
            planned_hz(&s.connections_at(3, &snapshot), 1),
            Some(14_250_000)
        );
        // Between moves: the latest one at or before the seq wins.
        assert_eq!(
            planned_hz(&s.connections_at(4, &snapshot), 1),
            Some(14_250_000)
        );
        assert_eq!(
            planned_hz(&s.connections_at(5, &snapshot), 1),
            Some(14_260_000)
        );
        assert_eq!(
            planned_hz(&s.connections_at(99, &snapshot), 1),
            Some(14_260_000)
        );
    }

    #[test]
    fn connections_at_leaves_a_connection_nobody_moved_on_its_planned_frequency() {
        let s = replay(&[started(1, 1_000), freq(2, 2_000, 1, 14_250_000)], 0);
        let snapshot = [wire(1, 14_230_000), wire(2, 7_200_000)];
        let at = s.connections_at(2, &snapshot);
        assert_eq!(planned_hz(&at, 1), Some(14_250_000));
        assert_eq!(planned_hz(&at, 2), Some(7_200_000));
        // With no moves at all the answer IS the snapshot — which is why every
        // never-moving fixture is green under the wrong implementations too.
        let unmoved = replay(&[started(1, 1_000)], 0);
        assert_eq!(unmoved.connections_at(1, &snapshot), snapshot.to_vec());
    }

    #[test]
    fn connections_at_the_last_seq_is_live_connections() {
        // The invariant that stops the two projections drifting: "as at the
        // latest seq" and "now" are the same question.
        let s = replay(
            &[
                started(1, 1_000),
                freq(2, 2_000, 1, 7_200_000),
                checkin(3, 3_000, 1, "W1AW"),
                freq(4, 4_000, 2, 14_300_000),
                freq(5, 5_000, 1, 7_250_000),
                checkin(6, 6_000, 2, "W1ABC"),
            ],
            0,
        );
        let snapshot = [wire(1, 7_100_000), wire(2, 14_230_000), wire(3, 3_900_000)];
        assert_eq!(
            s.connections_at(s.last_seq, &snapshot),
            s.live_connections(&snapshot)
        );
        // And strictly BEFORE the last move the two legitimately differ — the
        // whole reason `connections_at` exists.
        assert_ne!(
            s.connections_at(s.roster[0].added_seq, &snapshot),
            s.live_connections(&snapshot)
        );
    }

    #[test]
    fn a_via_corrected_after_a_move_reads_the_new_connection_as_at_the_add_seq() {
        // The `checkin.updated` edge: added at seq 2 on A,
        // B moved at seq 3, via corrected to B at seq 4. The correction fixes
        // WHICH way in; the check-in's own moment fixes WHEN — so B's PLANNED
        // frequency, the one B was on when the station actually arrived.
        let s = replay(
            &[
                started(1, 1_000),
                checkin_via(2, 2_000, 42, "W1AW", Some(via_connection(1))),
                freq(3, 3_000, 2, 14_250_000),
                edited_via(4, 4_000, 42, "W1AW", Some(via_connection(2))),
            ],
            0,
        );
        let entry = &s.roster[0];
        assert_eq!(entry.via, Some(via_connection(2)));
        assert_eq!(entry.added_seq, 2, "a correction does not move the add seq");
        let snapshot = [wire(1, 7_200_000), wire(2, 14_230_000)];
        let as_at = s.connections_at(entry.added_seq, &snapshot);
        assert_eq!(planned_hz(&as_at, 2), Some(14_230_000));
        assert_eq!(
            planned_hz(&s.live_connections(&snapshot), 2),
            Some(14_250_000)
        );
    }

    #[test]
    fn frequencies_as_at_cuts_the_run_off_inclusively_and_does_not_sort() {
        let run = [
            FrequencyMove {
                seq: 2,
                connection_id: connection(1),
                operating_frequency_hz: 1,
            },
            FrequencyMove {
                seq: 4,
                connection_id: connection(1),
                operating_frequency_hz: 2,
            },
            FrequencyMove {
                seq: 6,
                connection_id: connection(2),
                operating_frequency_hz: 3,
            },
        ];
        assert!(frequencies_as_at(run, 1).is_empty());
        assert_eq!(frequencies_as_at(run, 4).get(&connection(1)), Some(&2));
        assert_eq!(frequencies_as_at(run, 4).get(&connection(2)), None);
        assert_eq!(frequencies_as_at(run, 6).len(), 2);
    }

    #[test]
    #[should_panic(expected = "non-decreasing seq")]
    fn frequencies_as_at_refuses_a_run_that_breaks_the_ordering_precondition() {
        // The precondition is the fold's and the lateral's
        // to keep, and `take_while` on a broken one returns a plausible WRONG
        // map with no signal. The function still does not sort (that would hide
        // the broken caller); it names the caller instead, in debug builds.
        let out_of_order = [
            FrequencyMove {
                seq: 4,
                connection_id: connection(1),
                operating_frequency_hz: 2,
            },
            FrequencyMove {
                seq: 2,
                connection_id: connection(1),
                operating_frequency_hz: 1,
            },
        ];
        let _ = frequencies_as_at(out_of_order, 4);
    }

    #[test]
    fn an_edit_that_changes_via_derives_one_correction_carrying_both_structured_sides() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin_via(2, 2_500, 42, "W1AW", Some(via_connection(7))),
                edited_via(3, 3_000, 42, "W1AW", Some(via_connection(9))),
            ],
            0,
        );
        let via_corrections: Vec<&Correction> = s.roster[0]
            .corrections
            .iter()
            .filter(|c| c.field == CorrectionField::Via)
            .collect();
        assert_eq!(
            via_corrections.len(),
            1,
            "exactly one, like every other field"
        );
        assert_eq!(
            via_corrections[0].from,
            Some(CorrectionValue::Via(via_connection(7)))
        );
        assert_eq!(
            via_corrections[0].to,
            Some(CorrectionValue::Via(via_connection(9)))
        );
        assert_eq!(s.roster[0].via, Some(via_connection(9)));
    }

    #[test]
    fn a_free_text_via_round_trips_through_a_correction_byte_for_byte() {
        let typed = Via::Unlisted("Bill's phone patch — 2m simplex".to_owned());
        let s = replay(
            &[
                started(1, 1_000),
                checkin_via(2, 2_500, 42, "W1AW", Some(typed.clone())),
                edited_via(3, 3_000, 42, "W1AW", None),
            ],
            0,
        );
        let correction = s.roster[0]
            .corrections
            .iter()
            .find(|c| c.field == CorrectionField::Via)
            .expect("a via correction");
        assert_eq!(correction.from, Some(CorrectionValue::Via(typed)));
        assert_eq!(
            correction.to, None,
            "clearing derives `None` on the absent side"
        );
    }

    #[test]
    fn an_edit_that_leaves_via_alone_derives_no_via_correction() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin_via(2, 2_500, 42, "W1AW", Some(via_connection(7))),
                edited_via(3, 3_000, 42, "W1AW", Some(via_connection(7))),
            ],
            0,
        );
        assert!(
            !s.roster[0]
                .corrections
                .iter()
                .any(|c| c.field == CorrectionField::Via),
            "an unchanged field must not fabricate a correction"
        );
    }

    #[test]
    fn a_participants_edit_that_wipes_via_is_visible_as_a_correction_not_silent() {
        // `checkin.updated` carries the FULL post-edit set, so a writer that
        // fails to carry `via` forward destroys it. The fold's job is to make
        // that visible rather than to prevent it — the guard is the write path's.
        let s = replay(
            &[
                started(1, 1_000),
                checkin_via(2, 2_500, 42, "W1AW", Some(via_connection(7))),
                edited_via(3, 3_000, 42, "W1AW", None),
            ],
            0,
        );
        assert_eq!(s.roster[0].via, None);
        assert!(
            s.roster[0]
                .corrections
                .iter()
                .any(|c| c.field == CorrectionField::Via && c.to.is_none())
        );
    }

    // --- `relayed_by` through the fold --------------------------

    /// A relaying station, as the ordinary on-air case: a callsign with no
    /// NetRoll account behind it.
    fn relay_station(call: &str) -> Callsign {
        callsign(call)
    }

    /// A `checkin.added` carrying BOTH per-check-in facts, either, or neither —
    /// the shape the independence assertion needs.
    fn checkin_relayed(
        seq: u64,
        at: u64,
        id: u128,
        call: &str,
        via: Option<Via>,
        relayed_by: Option<Callsign>,
    ) -> SessionEvent {
        let mut event = checkin_via(seq, at, id, call, via);
        if let SessionEventBody::CheckinAdded {
            relayed_by: slot, ..
        } = &mut event.body
        {
            *slot = relayed_by;
        }
        event
    }

    fn edited_relayed(
        seq: u64,
        at: u64,
        id: u128,
        call: &str,
        via: Option<Via>,
        relayed_by: Option<Callsign>,
    ) -> SessionEvent {
        let mut event = edited_via(seq, at, id, call, via);
        if let SessionEventBody::CheckinUpdated {
            relayed_by: slot, ..
        } = &mut event.body
        {
            *slot = relayed_by;
        }
        event
    }

    #[test]
    fn a_checkin_added_carrying_a_relaying_station_projects_it_onto_the_roster_entry() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin_relayed(2, 2_500, 42, "W1AW", None, Some(relay_station("W3REL"))),
            ],
            0,
        );
        assert_eq!(s.roster[0].relayed_by, Some(relay_station("W3REL")));
    }

    #[test]
    fn a_checkin_added_without_a_relayed_by_key_folds_to_not_relayed() {
        let s = replay(&[started(1, 1_000), checkin(2, 2_500, 42, "W1AW")], 0);
        assert_eq!(
            s.roster[0].relayed_by, None,
            "`None` means NOT RELAYED, and it is what a field-less historical add folds to"
        );
    }

    #[test]
    fn a_way_in_and_a_relaying_station_are_independent_in_both_directions() {
        // An entry may carry both, one, or neither, and setting one never
        // reads or writes the other. Four entries, one per corner of the pair.
        let s = replay(
            &[
                started(1, 1_000),
                checkin_relayed(2, 2_100, 1, "W1AW", None, None),
                checkin_relayed(3, 2_200, 2, "W2BCD", Some(via_connection(7)), None),
                checkin_relayed(4, 2_300, 3, "W3CDE", None, Some(relay_station("W3REL"))),
                checkin_relayed(
                    5,
                    2_400,
                    4,
                    "W4DEF",
                    Some(via_connection(7)),
                    Some(relay_station("W3REL")),
                ),
            ],
            0,
        );
        let pairs: Vec<(bool, bool)> = s
            .roster
            .iter()
            .map(|e| (e.via.is_some(), e.relayed_by.is_some()))
            .collect();
        assert_eq!(
            pairs,
            vec![(false, false), (true, false), (false, true), (true, true)],
            "neither field may stand in for the other, in either direction"
        );
    }

    #[test]
    fn an_edit_that_changes_the_relaying_station_derives_one_text_correction() {
        // "it was W1ABC who relayed her, not W1ABD" is a corrected
        // MIS-ENTRY, the `via`/`callsign` class — so it DOES derive an
        // annotation, and it carries `Text` because a callsign is already the
        // text a reader reads. No third `CorrectionValue` variant.
        let s = replay(
            &[
                started(1, 1_000),
                checkin_relayed(2, 2_500, 42, "W1AW", None, Some(relay_station("W1ABC"))),
                edited_relayed(3, 3_000, 42, "W1AW", None, Some(relay_station("W1ABD"))),
            ],
            0,
        );
        let derived: Vec<&Correction> = s.roster[0]
            .corrections
            .iter()
            .filter(|c| c.field == CorrectionField::RelayedBy)
            .collect();
        assert_eq!(derived.len(), 1);
        assert_eq!(
            derived[0].from,
            Some(CorrectionValue::Text("W1ABC".to_owned()))
        );
        assert_eq!(
            derived[0].to,
            Some(CorrectionValue::Text("W1ABD".to_owned()))
        );
        assert_eq!(s.roster[0].relayed_by, Some(relay_station("W1ABD")));
    }

    #[test]
    fn an_edit_that_sets_or_clears_the_relaying_station_derives_a_one_sided_correction() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin_relayed(2, 2_500, 42, "W1AW", None, None),
                edited_relayed(3, 3_000, 42, "W1AW", None, Some(relay_station("W3REL"))),
                edited_relayed(4, 3_500, 42, "W1AW", None, None),
            ],
            0,
        );
        let derived: Vec<&Correction> = s.roster[0]
            .corrections
            .iter()
            .filter(|c| c.field == CorrectionField::RelayedBy)
            .collect();
        assert_eq!(derived.len(), 2, "a set and a clear are both corrections");
        assert!(derived[0].from.is_none(), "nothing was there to correct");
        assert_eq!(
            derived[0].to,
            Some(CorrectionValue::Text("W3REL".to_owned()))
        );
        assert!(derived[1].to.is_none(), "the clear has no `to` side");
        assert_eq!(s.roster[0].relayed_by, None);
    }

    #[test]
    fn an_edit_that_leaves_the_relaying_station_alone_derives_no_correction() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin_relayed(2, 2_500, 42, "W1AW", None, Some(relay_station("W3REL"))),
                edited_relayed(3, 3_000, 42, "W1AW", None, Some(relay_station("W3REL"))),
            ],
            0,
        );
        assert!(
            !s.roster[0]
                .corrections
                .iter()
                .any(|c| c.field == CorrectionField::RelayedBy),
            "an unchanged field must not fabricate a correction"
        );
    }

    #[test]
    fn the_note_pair_still_derives_no_correction_beside_a_relay_one() {
        // The contrast: a note is running commentary and derives
        // nothing; a relaying station is a corrected mis-entry and derives one.
        // Asserted together so a future author cannot read the relay derivation
        // as licence to give the notes one.
        let mut noted = edited_relayed(3, 3_000, 42, "W1AW", None, Some(relay_station("W3REL")));
        if let SessionEventBody::CheckinUpdated {
            notes, public_note, ..
        } = &mut noted.body
        {
            *notes = crate::check_in::parse_note("a staff note").expect("a valid note");
            *public_note = crate::check_in::parse_note("a public note").expect("a valid note");
        }
        let s = replay(
            &[
                started(1, 1_000),
                checkin_relayed(2, 2_500, 42, "W1AW", None, None),
                noted,
            ],
            0,
        );
        let fields: Vec<CorrectionField> =
            s.roster[0].corrections.iter().map(|c| c.field).collect();
        assert_eq!(
            fields,
            vec![CorrectionField::RelayedBy],
            "the relaying station annotates; neither note does"
        );
    }

    #[test]
    fn the_via_correction_annotates_after_the_eight_fields_that_shipped_before_it() {
        let s = replay(
            &[
                started(1, 1_000),
                checkin_via(2, 2_500, 42, "W1AW", Some(via_connection(7))),
                edited_via(3, 3_000, 42, "W1ABC", Some(via_connection(9))),
            ],
            0,
        );
        let fields: Vec<CorrectionField> =
            s.roster[0].corrections.iter().map(|c| c.field).collect();
        assert_eq!(
            fields,
            vec![CorrectionField::Callsign, CorrectionField::Via],
            "the derived order is deterministic and the TS reducer mirrors it"
        );
    }

    fn round_started(seq: u64, at: u64, round: u32) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: None,
            at,
            body: SessionEventBody::RoundStarted { round },
        }
    }

    // Three entries, one worked, one a no-answer, one uncalled, and the cursor
    // on the uncalled one: every thing an applied round start would move.
    fn a_round_in_progress() -> Vec<SessionEvent> {
        vec![
            started(1, 1_000),
            checkin(2, 2_000, 42, "W1AW"),
            checkin(3, 2_100, 43, "K1ABC"),
            checkin(4, 2_200, 44, "N1XYZ"),
            outcome_set(5, 3_000, 42, Some(StationOutcome::Worked)),
            outcome_set(6, 3_100, 43, Some(StationOutcome::NoAnswer { attempts: 2 })),
            cursor_moved(7, 3_200, Some(44)),
        ]
    }

    fn assert_ignored(before: SessionState, event: &SessionEvent) {
        let after = fold(before.clone(), event);
        assert_eq!(after.last_seq, event.seq, "an ignored round still advances");
        assert_eq!(
            SessionState {
                last_seq: before.last_seq,
                ..after
            },
            before,
            "round {:?} moves nothing",
            event.body
        );
    }

    fn history_of(state: &SessionState, id: u128) -> Vec<(u32, StationOutcome)> {
        state
            .roster
            .iter()
            .find(|e| e.check_in_id == Uuid::from_u128(id))
            .expect("the entry is on the roster")
            .outcome_history
            .clone()
    }

    #[test]
    fn an_applied_round_start_moves_each_outcome_into_history_and_clears_the_cursor() {
        let before = replay(&a_round_in_progress(), 0);
        let s = fold(before.clone(), &round_started(8, 4_000, 2));
        assert_eq!(history_of(&s, 42), vec![(1, StationOutcome::Worked)]);
        assert_eq!(
            history_of(&s, 43),
            vec![(1, StationOutcome::NoAnswer { attempts: 2 })]
        );
        assert_eq!(
            history_of(&s, 44),
            vec![],
            "an uncalled entry gains no item"
        );
        for id in [42, 43, 44] {
            assert_eq!(
                outcome_of(&s, id),
                None,
                "entry {id} starts the round uncalled"
            );
        }
        assert_eq!(s.working_check_in_id, None);
        assert_eq!(s.current_round(), 2);
    }

    #[test]
    fn an_applied_round_start_bumps_no_version_derives_nothing_and_reorders_nothing() {
        let before = replay(&a_round_in_progress(), 0);
        let after = fold(before.clone(), &round_started(8, 4_000, 2));
        let ids = |s: &SessionState| s.roster.iter().map(|e| e.check_in_id).collect::<Vec<_>>();
        assert_eq!(ids(&after), ids(&before));
        for (a, b) in after.roster.iter().zip(&before.roster) {
            assert_eq!(a.version, b.version);
            assert_eq!(a.corrections, b.corrections);
        }
        assert_eq!(after.lifecycle, before.lifecycle);
    }

    #[test]
    fn a_second_round_start_appends_to_history_in_round_order() {
        let mut log = a_round_in_progress();
        log.push(round_started(8, 4_000, 2));
        log.push(outcome_set(9, 4_100, 43, Some(StationOutcome::Worked)));
        log.push(outcome_set(
            10,
            4_200,
            44,
            Some(StationOutcome::NoAnswer { attempts: 1 }),
        ));
        log.push(round_started(11, 5_000, 3));
        let s = replay(&log, 0);
        assert_eq!(
            history_of(&s, 42),
            vec![(1, StationOutcome::Worked)],
            "no outcome in round 2 keeps only the round-1 item"
        );
        assert_eq!(
            history_of(&s, 43),
            vec![
                (1, StationOutcome::NoAnswer { attempts: 2 }),
                (2, StationOutcome::Worked)
            ]
        );
        assert_eq!(
            history_of(&s, 44),
            vec![(2, StationOutcome::NoAnswer { attempts: 1 })]
        );
        assert_eq!(s.current_round(), 3);
    }

    #[test]
    fn worked_survives_the_reset_and_a_no_answer_history_alone_is_not_worked() {
        let s = replay(
            &[a_round_in_progress(), vec![round_started(8, 4_000, 2)]].concat(),
            0,
        );
        let worked = |id: u128| {
            s.roster
                .iter()
                .find(|e| e.check_in_id == Uuid::from_u128(id))
                .expect("on the roster")
                .worked()
        };
        assert!(worked(42), "worked in round 1 stays worked in round 2");
        assert!(!worked(43), "a round-1 no-answer is not worked");
        assert!(!worked(44));
    }

    #[test]
    fn a_session_with_no_round_started_is_in_round_one() {
        assert_eq!(SessionState::default().current_round(), 1);
        assert_eq!(replay(&a_round_in_progress(), 0).current_round(), 1);
    }

    #[test]
    fn a_round_started_naming_round_zero_one_or_a_skip_is_ignored() {
        for round in [0, 1, 3, u32::MAX] {
            assert_ignored(
                replay(&a_round_in_progress(), 0),
                &round_started(8, 4_000, round),
            );
        }
    }

    #[test]
    fn a_repeat_of_the_current_round_or_a_skip_past_the_next_is_ignored() {
        let mut log = a_round_in_progress();
        log.push(round_started(8, 4_000, 2));
        log.push(outcome_set(9, 4_100, 42, Some(StationOutcome::Worked)));
        log.push(cursor_moved(10, 4_200, Some(43)));
        let in_round_two = replay(&log, 0);
        assert_eq!(in_round_two.current_round(), 2);
        assert_ignored(in_round_two.clone(), &round_started(11, 5_000, 2));
        assert_ignored(in_round_two, &round_started(11, 5_000, 4));
    }

    #[test]
    fn the_one_in_order_round_at_the_top_of_the_range_applies_without_overflow() {
        let base = SessionState {
            rounds_started: u32::MAX - 2,
            ..replay(&a_round_in_progress(), 0)
        };
        assert_eq!(base.current_round(), u32::MAX - 1);
        let s = fold(base, &round_started(8, 4_000, u32::MAX));
        assert_eq!(s.current_round(), u32::MAX);
        assert_eq!(s.working_check_in_id, None);
        assert_ignored(s, &round_started(9, 4_100, u32::MAX));
    }

    // `a_round_in_progress` ends with an applied `cursor.moved` at seq 7.
    fn roll_seq_after(event: SessionEvent) -> u64 {
        fold(replay(&a_round_in_progress(), 0), &event).roll_seq
    }

    #[test]
    fn a_fresh_session_has_roll_seq_zero() {
        assert_eq!(SessionState::default().roll_seq, 0);
        assert_eq!(replay(&two_on_the_roster(), 0).roll_seq, 0);
    }

    #[test]
    fn each_roll_kind_moves_the_roll_seq_when_its_arm_applies() {
        let no_answer = Some(StationOutcome::NoAnswer { attempts: 1 });
        for event in [
            worked_set(20, 9_000, Some(42)),
            worked_set(20, 9_000, None),
            outcome_set(20, 9_000, 43, no_answer),
            outcome_set(20, 9_000, 42, None),
            cursor_moved(20, 9_000, Some(43)),
            cursor_moved(20, 9_000, None),
            // A same-value write still applied: someone acted.
            cursor_moved(20, 9_000, Some(44)),
            round_started(20, 9_000, 2),
        ] {
            assert_eq!(roll_seq_after(event.clone()), 20, "{:?}", event.body);
        }
    }

    #[test]
    fn a_roll_kind_its_arm_ignores_leaves_the_roll_seq() {
        for event in [
            worked_set(20, 9_000, Some(999)),
            outcome_set(20, 9_000, 999, Some(StationOutcome::Worked)),
            cursor_moved(20, 9_000, Some(999)),
            round_started(20, 9_000, 3),
            round_started(20, 9_000, 1),
        ] {
            assert_eq!(roll_seq_after(event.clone()), 7, "{:?}", event.body);
        }
    }

    #[test]
    fn removing_the_working_entry_clears_the_cursor_but_leaves_the_roll_seq() {
        let s = fold(replay(&a_round_in_progress(), 0), &removed(20, 9_000, 44));
        assert_eq!(s.working_check_in_id, None);
        assert_eq!(s.roll_seq, 7);
    }

    #[test]
    fn non_roll_kinds_leave_the_roll_seq() {
        for event in [
            closed(20, 9_000),
            checkin(20, 9_000, 45, "N1CCK"),
            note_set(20, 9_000, Some("net note")),
        ] {
            assert_eq!(roll_seq_after(event.clone()), 7, "{:?}", event.body);
        }
    }

    /// Every kind token `SessionEventBody::kind()` can return, read out of that
    /// function's own `match` rather than restated here.
    ///
    /// An earlier form of this test asserted `kinds.len() == 14` about a
    /// fourteen-element literal it had just written: a FIFTEENTH variant would
    /// have left it green, which is the one thing it exists to make loud.
    /// `kind()`'s `match` is exhaustive, so a
    /// new variant forces a new arm there, and reading the arms is what makes
    /// this count derived instead of asserted against itself. The same
    /// `include_str!` idiom `roster_projection_sites.rs` uses, for the same
    /// reason.
    fn kind_tokens_declared_in_event_rs() -> Vec<String> {
        const EVENT_RS: &str = include_str!("event.rs");
        let body = EVENT_RS
            .split_once("pub fn kind(&self) -> &'static str {")
            .expect("kind() is declared in event.rs")
            .1;
        let body = body.split_once("\n    }").expect("kind()'s match closes").0;
        body.lines()
            .filter_map(|line| {
                let (_, after) = line.split_once("=> \"")?;
                Some(after.split_once('"')?.0.to_owned())
            })
            .collect()
    }

    #[test]
    fn adding_via_grows_no_new_event_kind() {
        // `via` rides the ordinary add/edit events.
        // A new `SessionEventBody` variant here would mean a correction event was
        // minted after all.
        let kinds = kind_tokens_declared_in_event_rs();
        assert_eq!(
            kinds,
            vec![
                "session.started",
                "frequency.changed",
                "checkin.added",
                "checkin.updated",
                "checkin.removed",
                "checkin.enriched",
                "roster.reordered",
                "roster.arranged",
                "station.worked-set",
                "session.note-set",
                "roster.order-mode-set",
                "session.closed",
                "ncs.stalled",
                "ncs.resumed",
                "control.handed-off",
                "station.blocked",
                "station.outcome-set",
                "cursor.moved",
                "round.started",
            ],
            "`via` added no kind: the vocabulary is the fourteen it was before `via`, \
             plus the arrangement, roll-call and enrichment kinds that came later"
        );
        assert!(
            kinds.contains(
                &SessionEventBody::CheckinAdded {
                    check_in_id: Uuid::nil(),
                    callsign: callsign("W1AW"),
                    client_event_id: None,
                    signal_report: None,
                    staying: StayingStatus::default(),
                    name: None,
                    location: None,
                    grid: None,
                    source: CheckInSource::Staff,
                    via: Some(via_connection(1)),
                    relayed_by: None,
                    added_by_callsign: None,
                }
                .kind()
                .to_owned()
            ),
            "the parse above reads the same vocabulary `kind()` actually returns"
        );
    }

    #[test]
    fn station_outcome_tokens_are_stable_lowercase_kebab() {
        assert_eq!(StationOutcome::Worked.as_str(), "worked");
        assert_eq!(
            StationOutcome::NoAnswer { attempts: 3 }.as_str(),
            "no-answer"
        );
    }

    #[test]
    fn worked_in_any_round_is_true_exactly_when_some_round_was_worked() {
        let no_answer = StationOutcome::NoAnswer { attempts: 2 };
        let worked = StationOutcome::Worked;
        for (outcome, history, expected) in [
            (None, vec![], false),
            (Some(worked), vec![], true),
            (Some(no_answer), vec![], false),
            (None, vec![(1, no_answer)], false),
            // History is written only once rounds exist, so these rows are
            // constructed directly: a round-1 `Worked` survives a round-2 reset.
            (None, vec![(1, worked)], true),
            (Some(no_answer), vec![(1, worked)], true),
            (Some(no_answer), vec![(1, no_answer), (2, no_answer)], false),
            (None, vec![(1, no_answer), (2, worked)], true),
        ] {
            assert_eq!(
                worked_in_any_round(outcome, &history),
                expected,
                "outcome {outcome:?} over history {history:?}"
            );
        }
    }

    #[test]
    fn outcomes_by_round_is_empty_when_no_round_has_an_outcome() {
        assert_eq!(outcomes_by_round(None, &[], 1), Vec::new());
    }

    #[test]
    fn outcomes_by_round_includes_the_current_round() {
        assert_eq!(
            outcomes_by_round(Some(StationOutcome::Worked), &[], 1),
            vec![(1, StationOutcome::Worked)]
        );
    }

    #[test]
    fn outcomes_by_round_lists_history_before_the_current_round() {
        let no_answer = StationOutcome::NoAnswer { attempts: 1 };
        assert_eq!(
            outcomes_by_round(Some(no_answer), &[(1, StationOutcome::Worked)], 2),
            vec![(1, StationOutcome::Worked), (2, no_answer)]
        );
    }

    #[test]
    fn outcomes_by_round_adds_nothing_for_an_uncalled_current_round() {
        let no_answer = StationOutcome::NoAnswer { attempts: 2 };
        assert_eq!(
            outcomes_by_round(None, &[(1, no_answer)], 2),
            vec![(1, no_answer)]
        );
    }

    #[test]
    fn outcomes_by_round_keeps_a_round_the_station_was_not_called_in_as_a_gap() {
        let worked = StationOutcome::Worked;
        assert_eq!(
            outcomes_by_round(None, &[(1, worked), (3, worked)], 4),
            vec![(1, worked), (3, worked)]
        );
    }

    #[test]
    fn the_via_correction_token_is_stable_lowercase_kebab() {
        assert_eq!(CorrectionField::Via.as_str(), "via");
    }

    // Three stations under worked-sink on a live session, in check-in order
    // 1, 2, 3.
    fn a_worked_sink_net() -> Vec<SessionEvent> {
        vec![
            started(1, 1_000),
            checkin(2, 2_000, 1, "W1AW"),
            checkin(3, 2_100, 2, "N1CCK"),
            checkin(4, 2_200, 3, "K1XYZ"),
            order_mode_set(5, 2_300, RosterOrderMode::WorkedSink),
        ]
    }

    fn view_ids(state: &SessionState) -> Vec<u128> {
        roster_view(state)
            .iter()
            .map(|e| e.check_in_id.as_u128())
            .collect()
    }

    fn base_ids(state: &SessionState) -> Vec<u128> {
        state
            .roster
            .iter()
            .map(|e| e.check_in_id.as_u128())
            .collect()
    }

    #[test]
    fn the_view_sinks_a_station_worked_this_round_below_the_rest() {
        let mut events = a_worked_sink_net();
        events.push(outcome_set(6, 3_000, 2, Some(StationOutcome::Worked)));
        let state = replay(&events, 0);
        assert_eq!(view_ids(&state), vec![1, 3, 2]);
        assert_eq!(base_ids(&state), vec![1, 2, 3]);
    }

    #[test]
    fn the_view_does_not_sink_a_no_answer_even_after_a_worked_round() {
        // Station 2 was worked in round 1 and did not answer in round 2: it is
        // still waiting this round, so it stays in place.
        let mut events = a_worked_sink_net();
        events.push(outcome_set(6, 3_000, 2, Some(StationOutcome::Worked)));
        events.push(round_started(7, 3_100, 2));
        events.push(outcome_set(
            8,
            3_200,
            2,
            Some(StationOutcome::NoAnswer { attempts: 1 }),
        ));
        events.push(outcome_set(9, 3_300, 1, Some(StationOutcome::Worked)));
        let state = replay(&events, 0);
        assert_eq!(view_ids(&state), vec![2, 3, 1]);
    }

    #[test]
    fn a_station_worked_only_in_an_earlier_round_does_not_sink() {
        let mut events = a_worked_sink_net();
        for (seq, id) in [(6, 1), (7, 2), (8, 3)] {
            events.push(outcome_set(
                seq,
                3_000 + seq,
                id,
                Some(StationOutcome::Worked),
            ));
        }
        events.push(round_started(9, 4_000, 2));
        events.push(outcome_set(10, 4_100, 2, Some(StationOutcome::Worked)));
        let state = replay(&events, 0);
        assert_eq!(view_ids(&state), vec![1, 3, 2]);
    }

    #[test]
    fn the_view_keeps_the_cursor_on_a_worked_station_in_the_waiting_group() {
        let mut events = a_worked_sink_net();
        events.push(outcome_set(6, 3_000, 1, Some(StationOutcome::Worked)));
        events.push(outcome_set(7, 3_100, 2, Some(StationOutcome::Worked)));
        events.push(cursor_moved(8, 3_200, Some(1)));
        let state = replay(&events, 0);
        assert_eq!(view_ids(&state), vec![1, 3, 2]);
    }

    #[test]
    fn the_view_in_manual_mode_is_the_base_order() {
        let mut events = a_worked_sink_net();
        events.push(outcome_set(6, 3_000, 1, Some(StationOutcome::Worked)));
        events.push(order_mode_set(7, 3_100, RosterOrderMode::Manual));
        let state = replay(&events, 0);
        assert_eq!(view_ids(&state), base_ids(&state));
    }

    #[test]
    fn the_view_of_a_closed_or_scheduled_session_is_the_base_order() {
        let mut events = a_worked_sink_net();
        events.push(outcome_set(6, 3_000, 1, Some(StationOutcome::Worked)));
        events.push(closed(7, 3_100));
        let closed_state = replay(&events, 0);
        assert_eq!(closed_state.lifecycle, SessionLifecycle::Closed);
        assert_eq!(view_ids(&closed_state), vec![1, 2, 3]);

        let unstarted: Vec<SessionEvent> = events
            .iter()
            .filter(|e| {
                !matches!(
                    e.body,
                    SessionEventBody::SessionStarted { .. } | SessionEventBody::SessionClosed
                )
            })
            .cloned()
            .collect();
        let scheduled_state = replay(&unstarted, 0);
        assert_eq!(scheduled_state.lifecycle, SessionLifecycle::Scheduled);
        assert_eq!(base_ids(&scheduled_state), vec![1, 2, 3]);
        assert_eq!(view_ids(&scheduled_state), vec![1, 2, 3]);
    }

    #[test]
    fn the_view_is_a_permutation_of_the_roster() {
        let mut events = a_worked_sink_net();
        events.push(outcome_set(6, 3_000, 1, Some(StationOutcome::Worked)));
        events.push(outcome_set(7, 3_100, 3, Some(StationOutcome::Worked)));
        let state = replay(&events, 0);
        let mut view = view_ids(&state);
        let mut base = base_ids(&state);
        assert_eq!(view, vec![2, 1, 3]);
        view.sort_unstable();
        base.sort_unstable();
        assert_eq!(view, base);
    }
}

#[cfg(test)]
mod arrangement_tests {
    use super::*;

    fn event(seq: u64, body: SessionEventBody) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: Some(Uuid::from_u128(300)),
            at: seq * 1_000,
            body,
        }
    }

    fn ids(order: &[u128]) -> Vec<Uuid> {
        order.iter().copied().map(Uuid::from_u128).collect()
    }

    fn started(seq: u64) -> SessionEvent {
        event(
            seq,
            SessionEventBody::SessionStarted {
                ncs_callsign: None,
                definition_id: Uuid::from_u128(7),
                definition_version: 1,
            },
        )
    }

    fn checkin(seq: u64, id: u128) -> SessionEvent {
        event(
            seq,
            SessionEventBody::CheckinAdded {
                check_in_id: Uuid::from_u128(id),
                callsign: crate::callsign::parse_callsign("W1AW").expect("valid"),
                client_event_id: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                name: None,
                location: None,
                grid: None,
                source: CheckInSource::Staff,
                via: None,
                relayed_by: None,
                added_by_callsign: None,
            },
        )
    }

    fn arranged(seq: u64, order: &[u128], by_ncs: bool) -> SessionEvent {
        event(
            seq,
            SessionEventBody::RosterArranged {
                order: ids(order),
                arranged: by_ncs,
            },
        )
    }

    fn reordered(seq: u64, order: &[u128]) -> SessionEvent {
        event(seq, SessionEventBody::RosterReordered { order: ids(order) })
    }

    fn removed(seq: u64, id: u128) -> SessionEvent {
        event(
            seq,
            SessionEventBody::CheckinRemoved {
                check_in_id: Uuid::from_u128(id),
            },
        )
    }

    fn base(state: &SessionState) -> Vec<u128> {
        state
            .roster
            .iter()
            .map(|e| e.check_in_id.as_u128())
            .collect()
    }

    fn view(state: &SessionState) -> Vec<u128> {
        roster_view(state)
            .iter()
            .map(|e| e.check_in_id.as_u128())
            .collect()
    }

    // Live, three stations in check-in order 1, 2, 3; the last membership
    // change is the add at seq 4.
    fn three_checked_in() -> Vec<SessionEvent> {
        vec![started(1), checkin(2, 1), checkin(3, 2), checkin(4, 3)]
    }

    fn after(extra: &[SessionEvent]) -> SessionState {
        replay(&[three_checked_in(), extra.to_vec()].concat(), 0)
    }

    #[test]
    fn an_arrangement_sets_the_base_order_and_marks_it_arranged() {
        let s = after(&[arranged(5, &[3, 1, 2], true)]);
        assert_eq!(base(&s), vec![3, 1, 2]);
        assert!(s.arranged);
    }

    #[test]
    fn a_precedence_arrangement_clears_an_earlier_one() {
        let s = after(&[
            arranged(5, &[3, 1, 2], true),
            arranged(6, &[1, 2, 3], false),
        ]);
        assert_eq!(base(&s), vec![1, 2, 3]);
        assert!(!s.arranged);
    }

    #[test]
    fn an_arrangement_folds_as_totally_as_a_reorder() {
        for order in [vec![3, 99, 1], vec![2], vec![], vec![99]] {
            let by_arrangement = after(&[arranged(5, &order, true)]);
            let by_reorder = after(&[reordered(5, &order)]);
            assert_eq!(base(&by_arrangement), base(&by_reorder), "{order:?}");
            assert_eq!(by_arrangement.roster, by_reorder.roster, "{order:?}");
        }
    }

    #[test]
    fn a_later_reorder_keeps_the_arrangement_flag() {
        let s = after(&[arranged(5, &[3, 1, 2], true), reordered(6, &[2, 3, 1])]);
        assert_eq!(base(&s), vec![2, 3, 1]);
        assert!(s.arranged);
    }

    #[test]
    fn a_check_in_after_an_arrangement_joins_the_end_and_keeps_the_flag() {
        let s = after(&[arranged(5, &[3, 1, 2], true), checkin(6, 4)]);
        assert_eq!(base(&s), vec![3, 1, 2, 4]);
        assert!(s.arranged);
    }

    #[test]
    fn only_an_arrangement_moves_the_flag() {
        let arranged_state = after(&[arranged(5, &[3, 1, 2], true)]);
        for other in [
            removed(6, 1),
            removed(6, 99),
            checkin(6, 4),
            event(
                6,
                SessionEventBody::RosterOrderModeSet {
                    mode: RosterOrderMode::WorkedSink,
                },
            ),
            event(6, SessionEventBody::RoundStarted { round: 2 }),
            event(6, SessionEventBody::SessionClosed),
            event(6, SessionEventBody::SessionNoteSet { note: None }),
        ] {
            assert!(
                fold(arranged_state.clone(), &other).arranged,
                "{:?}",
                other.body
            );
        }
        let unarranged = after(&[]);
        assert!(!fold(unarranged, &reordered(6, &[3, 2, 1])).arranged);
    }

    #[test]
    fn a_fresh_session_has_order_seq_zero() {
        assert_eq!(SessionState::default().order_seq, 0);
        assert_eq!(replay(&[started(1)], 0).order_seq, 0);
    }

    #[test]
    fn every_change_to_membership_or_order_moves_the_order_seq() {
        assert_eq!(after(&[]).order_seq, 4, "the last applied add");
        for event in [
            checkin(20, 4),
            removed(20, 2),
            arranged(20, &[3, 1, 2], true),
            arranged(20, &[1, 2, 3], false),
            // An identical permutation still applied: someone acted.
            arranged(20, &[1, 2, 3], true),
            reordered(20, &[2, 1, 3]),
            reordered(20, &[1, 2, 3]),
        ] {
            assert_eq!(fold(after(&[]), &event).order_seq, 20, "{:?}", event.body);
        }
    }

    #[test]
    fn an_event_that_changes_no_membership_or_order_leaves_the_order_seq() {
        for event in [
            checkin(20, 2),
            removed(20, 99),
            event(20, SessionEventBody::SessionNoteSet { note: None }),
            event(
                20,
                SessionEventBody::RosterOrderModeSet {
                    mode: RosterOrderMode::WorkedSink,
                },
            ),
            event(
                20,
                SessionEventBody::StationWorkedSet {
                    check_in_id: Some(Uuid::from_u128(1)),
                },
            ),
            event(
                20,
                SessionEventBody::StationOutcomeSet {
                    check_in_id: Uuid::from_u128(1),
                    outcome: Some(StationOutcome::Worked),
                },
            ),
            event(
                20,
                SessionEventBody::CursorMoved {
                    check_in_id: Some(Uuid::from_u128(2)),
                },
            ),
            event(20, SessionEventBody::RoundStarted { round: 2 }),
            event(20, SessionEventBody::SessionClosed),
        ] {
            assert_eq!(fold(after(&[]), &event).order_seq, 4, "{:?}", event.body);
        }
    }

    #[test]
    fn the_worked_sink_view_partitions_an_arrangement() {
        let s = after(&[
            arranged(5, &[3, 1, 2], true),
            event(
                6,
                SessionEventBody::RosterOrderModeSet {
                    mode: RosterOrderMode::WorkedSink,
                },
            ),
            event(
                7,
                SessionEventBody::StationOutcomeSet {
                    check_in_id: Uuid::from_u128(3),
                    outcome: Some(StationOutcome::Worked),
                },
            ),
        ]);
        assert_eq!(
            view(&s),
            vec![1, 2, 3],
            "worked last, waiting in arranged order"
        );
        assert_eq!(base(&s), vec![3, 1, 2], "the base keeps the arrangement");
    }
}

#[cfg(test)]
mod proptest_invariants {
    use super::*;
    use crate::check_in::EnrichmentSource;
    use proptest::prelude::*;

    fn arb_uuid() -> impl Strategy<Value = Uuid> {
        any::<u128>().prop_map(Uuid::from_u128)
    }

    // A small check_in_id pool so `checkin.added` collisions are exercised.
    fn arb_check_in_id() -> impl Strategy<Value = Uuid> {
        (0u128..4).prop_map(|i| Uuid::from_u128(i + 1))
    }

    fn arb_body() -> impl Strategy<Value = SessionEventBody> {
        let call = crate::callsign::parse_callsign("W1AW").expect("valid");
        prop_oneof![
            (arb_uuid(), any::<i32>()).prop_map(|(definition_id, definition_version)| {
                SessionEventBody::SessionStarted {
                    ncs_callsign: None,
                    definition_id,
                    definition_version,
                }
            }),
            (arb_uuid(), any::<i64>()).prop_map(|(connection_id, hz)| {
                SessionEventBody::FrequencyChanged {
                    connection_id,
                    operating_frequency_hz: hz,
                }
            }),
            (arb_check_in_id(), any::<Option<u128>>()).prop_map(move |(check_in_id, cid)| {
                SessionEventBody::CheckinAdded {
                    check_in_id,
                    callsign: call.clone(),
                    client_event_id: cid.map(Uuid::from_u128),
                    signal_report: None,
                    staying: StayingStatus::InAndOut,
                    name: None,
                    location: None,
                    grid: None,
                    source: CheckInSource::Staff,
                    via: None,
                    relayed_by: None,
                    added_by_callsign: None,
                }
            }),
            // A late fill over the same id pool, each optional drawn present and
            // absent independently, so entries that already hold a field and
            // entries that do not both meet a payload that carries it.
            (
                arb_check_in_id(),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
            )
                .prop_map(|(check_in_id, name, location, grid, qrz)| {
                    SessionEventBody::CheckinEnriched {
                        check_in_id,
                        name: name.then(|| {
                            crate::check_in::parse_name("Fred")
                                .expect("valid")
                                .expect("non-blank")
                        }),
                        location: location.then(|| {
                            crate::check_in::parse_location("Scottsdale, AZ")
                                .expect("valid")
                                .expect("non-blank")
                        }),
                        grid: grid.then(|| crate::profile::parse_grid("DM32af").expect("valid")),
                        source: if qrz {
                            EnrichmentSource::Qrz
                        } else {
                            EnrichmentSource::Hamcall
                        },
                    }
                }),
            // A worked-set cursor move (Some on-roster / off-roster /
            // None) so the replay-composition property exercises the new kind.
            any::<Option<u128>>().prop_map(|id| SessionEventBody::StationWorkedSet {
                check_in_id: id.map(|i| Uuid::from_u128((i % 4) + 1)),
            }),
            // Arrangements over the same small id pool, so orders that omit an
            // entry or name an absent one occur alongside full permutations.
            (
                prop::collection::vec(arb_check_in_id(), 0..6),
                any::<bool>()
            )
                .prop_map(|(order, arranged)| SessionEventBody::RosterArranged { order, arranged }),
            // The roll-call kinds, over the same small id pool so on-roster and
            // off-roster targets both occur, with every outcome shape.
            (
                arb_check_in_id(),
                prop_oneof![
                    Just(None),
                    Just(Some(StationOutcome::Worked)),
                    (1u8..=3).prop_map(|attempts| Some(StationOutcome::NoAnswer { attempts })),
                ],
            )
                .prop_map(|(check_in_id, outcome)| {
                    SessionEventBody::StationOutcomeSet {
                        check_in_id,
                        outcome,
                    }
                }),
            any::<Option<u128>>().prop_map(|id| SessionEventBody::CursorMoved {
                check_in_id: id.map(|i| Uuid::from_u128((i % 4) + 1)),
            }),
            // Mostly small rounds, 0 included, so in-order, repeated, skipped and
            // below-current starts all occur within a generated log; the top of
            // the range proves the fold total over the whole payload range (the
            // overflow at the top is the top-of-range unit test's, since a
            // generated count never gets there).
            prop_oneof![
                8 => 0u32..=4,
                1 => Just(u32::MAX - 1),
                1 => Just(u32::MAX),
            ]
            .prop_map(|round| SessionEventBody::RoundStarted { round }),
            Just(SessionEventBody::SessionNoteSet { note: None }),
            // The session-scoped ordering mode, so the total/
            // panic-free and replay-composition properties cover the new kind.
            any::<bool>().prop_map(|sink| SessionEventBody::RosterOrderModeSet {
                mode: if sink {
                    RosterOrderMode::WorkedSink
                } else {
                    RosterOrderMode::Manual
                },
            }),
            Just(SessionEventBody::SessionClosed),
            // The control-axis kinds, so the replay-composition and
            // idempotency properties exercise stall/resume/handoff too.
            Just(SessionEventBody::NcsStalled),
            Just(SessionEventBody::NcsResumed),
            arb_uuid().prop_map(|new_ncs_account_id| SessionEventBody::ControlHandedOff {
                new_ncs_callsign: None,
                new_ncs_account_id,
            }),
        ]
    }

    // A valid ordered log: strictly increasing `seq` from 1 (arbitrary positive
    // gaps), arbitrary `at`/`actor_id`, a mix of the four bodies.
    fn arb_log() -> impl Strategy<Value = Vec<SessionEvent>> {
        prop::collection::vec(
            (1u64..=5, any::<u64>(), any::<Option<u128>>(), arb_body()),
            0..12,
        )
        .prop_map(|specs| {
            let mut seq = 0u64;
            specs
                .into_iter()
                .map(|(gap, at, actor, body)| {
                    seq += gap;
                    SessionEvent {
                        seq,
                        actor_id: actor.map(Uuid::from_u128),
                        at,
                        body,
                    }
                })
                .collect()
        })
    }

    fn fold_all(events: &[SessionEvent]) -> SessionState {
        events.iter().fold(SessionState::default(), fold)
    }

    proptest! {
        // Property A — determinism: replay is a pure function of the ordered
        // input, and equals folding the log by hand.
        #[test]
        fn a_replay_is_deterministic(log in arb_log()) {
            prop_assert_eq!(replay(&log, 0), replay(&log, 0));
            prop_assert_eq!(fold_all(&log), replay(&log, 0));
        }

        // Property B(i) — replaying the whole log twice equals once: every
        // event in the second pass has `seq <= last_seq` and is inert, for
        // every kind.
        #[test]
        fn b_i_reapplying_the_log_is_inert(log in arb_log()) {
            let once = replay(&log, 0);
            let twice: Vec<SessionEvent> = log.iter().chain(log.iter()).cloned().collect();
            prop_assert_eq!(replay(&twice, 0), once);
        }

        // Property B(ii) — a `checkin.added` re-emitted at a NEW advancing
        // `seq` with a `check_in_id` already present does not grow the roster.
        #[test]
        fn b_ii_duplicate_check_in_id_does_not_grow_roster(log in arb_log()) {
            let base = replay(&log, 0);
            if let Some(existing) = base.roster.first().map(|r| r.check_in_id) {
                let call = crate::callsign::parse_callsign("N1CCK").expect("valid");
                let mut extended = log.clone();
                extended.push(SessionEvent {
                    seq: base.last_seq + 1,
                    actor_id: None,
                    at: u64::MAX,
                    body: SessionEventBody::CheckinAdded {
                        check_in_id: existing,
                        callsign: call,
                        client_event_id: None,
                        signal_report: None,
                        staying: StayingStatus::InAndOut,
                        name: None,
                        location: None,
                        grid: None,
                        source: CheckInSource::Staff,
                        via: None,
                        relayed_by: None,
                        added_by_callsign: None,
                    },
                });
                prop_assert_eq!(replay(&extended, 0).roster.len(), base.roster.len());
            }
        }

        // Property C — replay composition / resume-correctness: for any split
        // `since`, folding the tail (`seq > since`) onto the prefix state
        // equals the full fold; and `replay(log, since)` reproduces exactly the
        // tail's contribution from empty. (clause 3.)
        #[test]
        fn c_replay_composition(log in arb_log(), split in any::<u64>()) {
            let max_seq = log.last().map(|e| e.seq).unwrap_or(0);
            let since = if max_seq == 0 { 0 } else { split % (max_seq + 1) };

            let whole = replay(&log, 0);

            let prefix: Vec<SessionEvent> =
                log.iter().filter(|e| e.seq <= since).cloned().collect();
            let tail: Vec<SessionEvent> =
                log.iter().filter(|e| e.seq > since).cloned().collect();

            let prefix_state = replay(&prefix, 0);
            let composed = tail.iter().fold(prefix_state, fold);
            prop_assert_eq!(composed, whole);

            // The delta a resuming client applies (from empty over the tail)
            // is exactly what `replay(log, since)` produces.
            prop_assert_eq!(replay(&log, since), replay(&tail, 0));
        }
    }
}
