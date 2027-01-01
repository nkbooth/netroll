// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The session's wire bodies and how each is folded from the event log.
//! The owner summary and the redacted public view are distinct types on purpose.

use netroll_adapters::pg::session_events::{
    OutcomeHistoryItemWire, outcome_history_wire, outcome_wire,
};
use netroll_domain::authz::Role;
use netroll_domain::callsign::{Callsign, parse_callsign};
use netroll_domain::fold::{
    Correction, CorrectionValue, RosterEntry, SessionLifecycle, SessionState, replay, roster_view,
};
use netroll_domain::net::wire::{NetConnectionWire, ViaWire, resolve_via, via_label, via_of};
use netroll_domain::next_station::next_station;
use netroll_domain::ports::live::{DefinitionSnapshot, NetSessionRow};
use serde::Serialize;
use uuid::Uuid;

use super::reader::SessionReader;
use crate::http::problem::ApiError;
use crate::http::rfc3339;
use crate::state::LiveState;
use crate::use_cases::session_read::{SessionRead, account_callsign};

/// One derived field correction on the wire, the amber annotation source.
/// `from`/`to` are display strings (`null` when the field was absent on that
/// side). Owner-console only.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CorrectionBody {
    field: &'static str,
    from: Option<String>,
    to: Option<String>,
    at: String,
}

/// One roster station on the wire (camelCase), projected from the folded log.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RosterEntryBody {
    check_in_id: Uuid,
    callsign: String,
    added_at: String,
    added_by: Option<Uuid>,
    /// `staff`/`self`. Always projected, so a required wire field.
    source: &'static str,
    /// Staff-console only; the redacted [`PublicRosterEntry`] does not carry it.
    #[serde(skip_serializing_if = "Option::is_none")]
    signal_report: Option<String>,
    /// Always projected (the fold defaults it), so a required wire field.
    staying: &'static str,
    /// Edit-only; omitted when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Edit-only; omitted when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<String>,
    /// Staff-console only: a grid is a MORE precise location than the free-text
    /// field the public roster already withholds.
    #[serde(skip_serializing_if = "Option::is_none")]
    grid: Option<String>,
    /// Always projected. Crosses the public wire too: an observer who can see
    /// the ORDER a precedence sort produced needs the reason for it, and the one
    /// case the feature exists for is a station holding emergency traffic.
    precedence: &'static str,
    /// Omitted when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    traffic: Option<i64>,
    /// The STAFF note. Never crosses the public wire; `public_note` beside it
    /// always does.
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    /// Prose written FOR the observer; rides both this owner body and the
    /// redacted [`PublicRosterEntry`], through the same `parse_note` guard.
    #[serde(skip_serializing_if = "Option::is_none")]
    public_note: Option<String>,
    /// Always projected; drives the worked-dim treatment. Staff-console only.
    /// DERIVED: worked in any round of this session, never stored.
    worked: bool,
    /// This round's outcome token — `worked`, `no-answer` or `none` — the
    /// `station.outcome-set` payload's own vocabulary, so the browser parses one.
    /// Staff-console only, like `worked`.
    outcome: &'static str,
    /// No-answers this round; 0 unless `outcome` is `no-answer`.
    attempts: u8,
    /// Earlier rounds' outcomes, oldest first, in `outcome`'s vocabulary. The
    /// browser derives `worked` from it as the server does; without it a station
    /// worked in round 1 would read unworked there after the reset.
    /// Staff-console only, like `outcome`.
    outcome_history: Vec<OutcomeHistoryItemWire>,
    /// The optimistic-concurrency version the modal sends back as `expectedVersion`.
    version: u64,
    /// Omitted when nobody recorded one. STRUCTURED, not a label: the browser
    /// holds the session's connection set and resolves the label itself, which
    /// keeps the wire from carrying a second, staler answer to "what is this
    /// connection called". The webhook is the one surface that carries both,
    /// because it has no browser to resolve in.
    #[serde(skip_serializing_if = "Option::is_none")]
    via: Option<ViaWire>,
    /// A bare callsign, NOT a structured object: a callsign is already the text a
    /// person reads, so a label sibling would imply a resolution step that does
    /// not exist. Owner-console only: it names a third-party station that never
    /// checked in, which puts it with `added_by` and not with `via`.
    #[serde(skip_serializing_if = "Option::is_none")]
    relayed_by: Option<String>,
    /// Who logged a staff check-in, by the callsign stored at add. Owner-console
    /// only, with `added_by`; omitted for a self check-in and when none was stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    added_by_callsign: Option<String>,
    /// Owner-console only.
    corrections: Vec<CorrectionBody>,
}

/// The folded session summary — the response body of start (201), close (200),
/// and GET (200). Every projected field comes from folding the event log; the
/// frozen `definition` snapshot comes from the session's own captured copy.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionSummaryBody {
    id: Uuid,
    definition_id: Uuid,
    definition_version: i32,
    lifecycle: &'static str,
    /// Every way this session is reachable RIGHT NOW: the frozen snapshot's
    /// connection set with each `frequency.changed` overlaid. Beside the frozen
    /// `definition`, not instead of it: one is what the net is doing now, the
    /// other what it was set up to do. The console renders this one.
    connections: Vec<NetConnectionWire>,
    started_at: Option<String>,
    closed_at: Option<String>,
    duration_seconds: Option<i64>,
    /// The highest `seq` folded into this summary; the WS client passes it back
    /// as `?since=` to resume.
    pub(crate) latest_seq: u64,
    participant_count: usize,
    /// Present-null when absent, NOT omitted: the console reads it to render the
    /// working cursor.
    working_check_in_id: Option<Uuid>,
    /// Operator-only; the public view never carries it.
    net_note: Option<String>,
    /// `manual`/`worked-sink`. The roster here is the BASE order; the console
    /// applies the worked-sink view itself. Rides the public view too, whose
    /// roster arrives already in view order.
    roster_order_mode: &'static str,
    /// `active`/`stalled`. Public radio data (a paused net is visibly frozen), so
    /// it rides BOTH this owner summary and the public view.
    control_state: &'static str,
    /// Owner summary only; an operator id is redacted from the public view.
    active_ncs_account_id: Option<Uuid>,
    /// Net control's callsign as stored when that account took control (the
    /// start, or the last hand-off or claim), so a rename mid-net or after the
    /// close, or the account's deletion, leaves it as it was. Present-null when
    /// none was stored, which includes a session whose control events predate
    /// the field. Owner summary only: the public view names no operator.
    active_ncs_callsign: Option<String>,
    /// The callsign of the operator who closed the session, recovered from the
    /// `session.closed` event's actor; present-null for the presence monitor's
    /// actorless close and for a session that is not closed. Owner summary only:
    /// the public view names no operator.
    closed_by: Option<String>,
    /// Whether the presence monitor closed the session, with no operator
    /// acting: `true` only for a `session.closed` event that carries no actor.
    /// `false` while the session is not closed and for any operator's close,
    /// one whose account can no longer be named included, so a null
    /// `closed_by` alone never reads as the automatic close. Owner summary only.
    closed_automatically: bool,
    /// The roll call's current round, 1 before any `round.started`. Owner
    /// summary only: a console that loads mid-net seeds its out-of-order guard
    /// from it, or it would ignore the next real round start.
    round: u32,
    /// The roll seq the roll-call commands' `expectedRollSeq` is compared
    /// against. Owner summary only, because the commands are NCS-only.
    roll_seq: u64,
    /// The order seq the arrangement's `expectedOrderSeq` is compared against.
    /// Owner summary only, because arranging is NCS-only.
    order_seq: u64,
    /// Whether net control chose the base order. Owner summary only: the public
    /// page has no use for it, and its snapshot does not carry it either.
    arranged: bool,
    /// The check-in net control calls next, from `next_station`. Present-null
    /// when there is none, so a reader never confuses "nobody" with "not sent".
    next: Option<Uuid>,
    /// Everyone has been called this round and nobody is being worked. Owner
    /// summary only: only the console's strip reads it.
    round_complete: bool,
    /// The VIEWER'S OWN resolved role, computed server-side by the SAME
    /// `resolve_role` the capability gate uses. Client UX only: every mutation
    /// stays server-enforced.
    viewer_role: Role,
    roster: Vec<RosterEntryBody>,
    definition: DefinitionSnapshot,
}

/// One roster station on the PUBLIC wire: the REDACTED projection of
/// [`RosterEntryBody`].
///
/// `addedBy` is omitted: an account-less viewer has no need for it, and public
/// surfaces strip every operator-identifying field. `checkInId` IS kept: it
/// identifies the roster ROW, the frontend keys each rendered row on it, and it
/// already crosses the public wire on every live `checkin.added` delta, so a
/// snapshot without it would collide every initial row onto one key.
///
/// A distinct DTO, never an auth-aware toggle on the owner body: a shared struct
/// with conditional serialization would make the next field's default LEAK. The
/// default answer for a NEW per-check-in field here is NO. Which fields are
/// withheld is stated by `build_public_view`'s destructure, and
/// `roster_projection_sites.rs` reds when that set moves.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PublicRosterEntry {
    check_in_id: Uuid,
    callsign: String,
    added_at: String,
    /// Public PROVENANCE, not PII: a two-value flag driving the Self badge.
    source: &'static str,
    /// An observer needs to know who is staying for comments to follow the net.
    staying: &'static str,
    /// The public stream already carries the ORDER a precedence sort produces;
    /// this is the label that explains it.
    precedence: &'static str,
    /// Omitted when absent, per the shipped omit-optional rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    traffic: Option<i64>,
    /// The STAFF note is NOT here and must never be: the split exists so an
    /// operator keeps a private channel.
    #[serde(skip_serializing_if = "Option::is_none")]
    public_note: Option<String>,
    /// A deliberate YES: an observer watching a cross-mode net wants to know who
    /// is on the radio and who is on the internet. The connection id is a
    /// snapshot-local identifier this view already publishes in `connections`,
    /// neither an account nor an operator identity; the free-text variant is
    /// operator prose in the same category as the public note.
    #[serde(skip_serializing_if = "Option::is_none")]
    via: Option<ViaWire>,
    /// The entry's applied-edit count, as the owner body carries it: not an
    /// identity, not a location, and already implied by every public
    /// `checkin.updated` and `checkin.enriched` delta. The participant's own
    /// staying toggle sends it back as `expectedVersion`; without it a page
    /// loaded after any edit sent a browser-made counter the server had moved
    /// past, and the toggle was dead until a lucky reload.
    version: u64,
}

/// The REDACTED public session view: the body of the account-less
/// `GET /api/net-sessions/{id}/live` and the public WS `snapshot` frame. The
/// SAME fold as [`SessionSummaryBody`], projected without the ids a public
/// viewer must never see: `definitionId`/`definitionVersion` are omitted because
/// an unlisted net's id is itself the access capability, and roster entries drop
/// `addedBy`. The `definition` snapshot is KEPT: it is already public net data
/// and the viewer needs the title.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PublicSessionView {
    id: Uuid,
    lifecycle: &'static str,
    /// Public radio data: how to get on a net is what an account-less viewer
    /// came for. See [`SessionSummaryBody::connections`].
    connections: Vec<NetConnectionWire>,
    started_at: Option<String>,
    closed_at: Option<String>,
    duration_seconds: Option<i64>,
    /// The highest `seq` folded into this view; the public WS client resumes
    /// from it.
    pub(crate) latest_seq: u64,
    participant_count: usize,
    /// Public radio data, unlike the net note. Present-null when absent.
    working_check_in_id: Option<Uuid>,
    /// Public radio data (a paused net is visibly frozen); the operator id
    /// behind it is not.
    control_state: &'static str,
    /// The ordering mode in force. The roster below is served in that mode's
    /// view order, so it names nothing the viewer cannot already see, and the
    /// public page gains no affordance from it.
    roster_order_mode: &'static str,
    /// The check-in net control calls next, the same answer the owner summary
    /// carries; present-null when there is none. The participant page lights
    /// "You're next up" from it and computes nothing itself.
    next: Option<Uuid>,
    roster: Vec<PublicRosterEntry>,
    definition: DefinitionSnapshot,
}

/// The stable lifecycle token for the wire: the stored `net_sessions.lifecycle`
/// vocabulary.
fn lifecycle_str(lifecycle: SessionLifecycle) -> &'static str {
    match lifecycle {
        SessionLifecycle::Scheduled => "scheduled",
        SessionLifecycle::Live => "live",
        SessionLifecycle::Closed => "closed",
    }
}

/// Assembles the summary from the frozen snapshot row and the folded run-state.
///
/// The fold is the source of truth for every PROJECTED field; the row's frozen
/// columns are consulted only as a defensive fallback for the fold's `Option`s,
/// which are always `Some` for a started session and equal to the columns by
/// construction.
pub(crate) fn build_summary(
    row: &NetSessionRow,
    folded: &SessionState,
    viewer_role: Role,
) -> SessionSummaryBody {
    let duration_seconds = match (folded.started_at, folded.closed_at) {
        // `close_session` clamps closed_at >= started_at, so this never underflows.
        (Some(started), Some(closed)) => Some((closed.saturating_sub(started) / 1000) as i64),
        _ => None,
    };
    // Resolved ONCE for the whole projection: a correction's `from`/`to` become
    // labels against it, and the body's `connections` field is the same list.
    let connections = folded.live_connections(&row.definition_snapshot.connections);
    let roster: Vec<RosterEntryBody> = folded
        .roster
        .iter()
        .map(|entry| {
            // EXHAUSTIVE destructure, no `..` rest pattern: a new `RosterEntry`
            // field must fail to compile HERE until a human decides whether this
            // projection carries it.
            let RosterEntry {
                check_in_id,
                callsign,
                added_at,
                added_by,
                source,
                signal_report,
                staying,
                name,
                location,
                grid,
                precedence,
                traffic,
                notes,
                public_note,
                outcome,
                // Crosses because the browser derives `worked` from it too: a
                // station worked in an earlier round must not read unworked there.
                outcome_history,
                version,
                via,
                relayed_by,
                added_by_callsign,
                corrections,
                // A log cursor is not a fact about the station and reaches no wire.
                added_seq: _,
            } = entry;
            let (outcome_token, attempts) = outcome_wire(*outcome);
            RosterEntryBody {
                check_in_id: *check_in_id,
                callsign: callsign.as_str().to_owned(),
                added_at: rfc3339(*added_at),
                added_by: *added_by,
                source: source.as_str(),
                signal_report: signal_report.as_ref().map(|r| r.as_str().to_owned()),
                staying: staying.as_str(),
                name: name.as_ref().map(|n| n.as_str().to_owned()),
                location: location.as_ref().map(|l| l.as_str().to_owned()),
                grid: grid.as_ref().map(|g| g.as_str().to_owned()),
                precedence: precedence.as_str(),
                traffic: traffic.map(|t| t.get() as i64),
                notes: notes.as_ref().map(|n| n.as_str().to_owned()),
                public_note: public_note.as_ref().map(|n| n.as_str().to_owned()),
                worked: entry.worked(),
                outcome: outcome_token,
                attempts,
                outcome_history: outcome_history_wire(outcome_history),
                version: *version,
                via: via.as_ref().map(via_of),
                relayed_by: relayed_by.as_ref().map(|c| c.as_str().to_owned()),
                added_by_callsign: added_by_callsign.as_ref().map(|c| c.as_str().to_owned()),
                corrections: corrections
                    .iter()
                    .map(|correction| correction_body(correction, &connections))
                    .collect(),
            }
        })
        .collect();
    let next = next_station(folded);
    SessionSummaryBody {
        roster_order_mode: folded.roster_order_mode.as_str(),
        id: row.id,
        definition_id: folded.definition_id.unwrap_or(row.definition_id),
        definition_version: folded.definition_version.unwrap_or(row.definition_version),
        lifecycle: lifecycle_str(folded.lifecycle),
        connections,
        started_at: folded.started_at.map(rfc3339),
        closed_at: folded.closed_at.map(rfc3339),
        duration_seconds,
        latest_seq: folded.last_seq,
        participant_count: roster.len(),
        working_check_in_id: folded.working_check_in_id,
        net_note: folded.net_note.as_ref().map(|n| n.as_str().to_owned()),
        control_state: folded.control_state.as_str(),
        active_ncs_account_id: folded.active_ncs_account_id,
        active_ncs_callsign: folded
            .active_ncs_callsign
            .as_ref()
            .map(|c| c.as_str().to_owned()),
        // Not in the fold, which keeps no closer: [`summary_of`] takes
        // both from the read of the log.
        closed_by: None,
        closed_automatically: false,
        round: folded.current_round(),
        roll_seq: folded.roll_seq,
        order_seq: folded.order_seq,
        arranged: folded.arranged,
        next: next.check_in_id(),
        round_complete: next.round_complete(),
        viewer_role,
        roster,
        definition: row.definition_snapshot.clone(),
    }
}

/// Assembles the REDACTED public view. Same fold source as [`build_summary`],
/// projected WITHOUT `definitionId`/`definitionVersion` and with each roster
/// entry stripped of `addedBy`.
pub(crate) fn build_public_view(row: &NetSessionRow, folded: &SessionState) -> PublicSessionView {
    let duration_seconds = match (folded.started_at, folded.closed_at) {
        (Some(started), Some(closed)) => Some((closed.saturating_sub(started) / 1000) as i64),
        _ => None,
    };
    // The view, not the base: the public wire carries no outcome, so the public
    // page cannot sink a worked station itself. The owner summary keeps the base
    // order its reducer folds.
    let roster: Vec<PublicRosterEntry> = roster_view(folded)
        .into_iter()
        .map(|entry| {
            // EXHAUSTIVE destructure, no `..` rest pattern: a new `RosterEntry`
            // field must fail to compile HERE until a human decides whether the
            // PUBLIC projection carries it, and the default answer is NO. A
            // "parity" change here is a privacy regression, not a fix.
            //
            // `added_by` is the redaction this DTO exists for. `relayed_by` names
            // a third-party station that never checked in, so it goes with
            // `added_by`. `grid` is a MORE precise location than the free-text
            // `location` already withheld. `added_seq` is a log cursor. The STAFF
            // `notes` stay private; the note split exists so they can.
            // `roster_projection_sites.rs` reds when a field crosses in either
            // direction; `api_self_check_in.rs` asserts the exact public key set.
            let RosterEntry {
                check_in_id,
                callsign,
                added_at,
                source,
                staying,
                precedence,
                traffic,
                public_note,
                via,
                relayed_by: _,
                added_by: _,
                // Names an operator, so it goes with `added_by`.
                added_by_callsign: _,
                added_seq: _,
                signal_report: _,
                name: _,
                location: _,
                grid: _,
                notes: _,
                // Roll-call outcomes are staff-console data, as `worked` always
                // was here.
                outcome: _,
                outcome_history: _,
                version,
                corrections: _,
            } = entry;
            PublicRosterEntry {
                check_in_id: *check_in_id,
                callsign: callsign.as_str().to_owned(),
                added_at: rfc3339(*added_at),
                source: source.as_str(),
                // Unconditional on the net's visibility: an unlisted net's
                // link-token holder sees these too.
                staying: staying.as_str(),
                precedence: precedence.as_str(),
                traffic: traffic.map(|t| t.get() as i64),
                public_note: public_note.as_ref().map(|n| n.as_str().to_owned()),
                via: via.as_ref().map(via_of),
                version: *version,
            }
        })
        .collect();
    PublicSessionView {
        id: row.id,
        lifecycle: lifecycle_str(folded.lifecycle),
        connections: folded.live_connections(&row.definition_snapshot.connections),
        started_at: folded.started_at.map(rfc3339),
        closed_at: folded.closed_at.map(rfc3339),
        duration_seconds,
        latest_seq: folded.last_seq,
        participant_count: roster.len(),
        // The worked-station cursor is public radio data; the net note is not.
        working_check_in_id: folded.working_check_in_id,
        // A paused net is visibly frozen; the operator id behind it is not projected.
        control_state: folded.control_state.as_str(),
        roster_order_mode: folded.roster_order_mode.as_str(),
        next: next_station(folded).check_in_id(),
        roster,
        definition: row.definition_snapshot.clone(),
    }
}

/// The summary of a session already read. It cannot fail: every read is done.
pub(crate) fn summary_of(read: &SessionRead, viewer_role: Role) -> SessionSummaryBody {
    SessionSummaryBody {
        closed_by: read.closed_by.clone(),
        closed_automatically: read.closed_automatically,
        ..build_summary(&read.row, &read.folded, viewer_role)
    }
}

impl SessionReader {
    /// Folds an already-loaded session row's log into its summary — the shared
    /// core [`Self::session_summary`] and `get_session` (which already holds the row
    /// from its ownership check) both use, so a reload never re-fetches the row
    /// it just fetched.
    pub(crate) async fn session_summary_from_row(
        &self,
        row: &NetSessionRow,
        viewer_role: Role,
    ) -> Result<SessionSummaryBody, ApiError> {
        let read = SessionRead::load(
            self.session_events.as_ref(),
            self.accounts.as_ref(),
            row.clone(),
        )
        .await?;
        Ok(summary_of(&read, viewer_role))
    }

    /// The callsign to store as net control's when `account_id` takes control:
    /// `None` when it has none, or one that no longer parses, which never blocks the
    /// start, hand-off or claim it names.
    pub(super) async fn control_callsign(
        &self,
        account_id: Uuid,
    ) -> Result<Option<Callsign>, ApiError> {
        Ok(account_callsign(self.accounts.as_ref(), account_id)
            .await?
            .and_then(|call| parse_callsign(&call).ok()))
    }

    /// Loads a session and folds its log into the summary. A missing session → 404.
    /// `viewer_role` is the acting account's already-resolved role, threaded from
    /// the handler's authorization rather than re-read.
    pub(super) async fn session_summary(
        &self,
        session_id: Uuid,
        viewer_role: Role,
    ) -> Result<SessionSummaryBody, ApiError> {
        let row = self.access.find(session_id).await?;
        self.session_summary_from_row(&row, viewer_role).await
    }
}

/// Folds an already-loaded session row's log into the REDACTED public view — the
/// shared core the public GET and public WS snapshot both use.
pub(crate) async fn public_view_from_row(
    live: &LiveState,
    row: &NetSessionRow,
) -> Result<PublicSessionView, ApiError> {
    let events = live.session_events.events_since(row.id, 0).await?;
    let folded = replay(&events, 0);
    Ok(build_public_view(row, &folded))
}

/// Maps a fold-derived [`Correction`] to its wire body.
///
/// `connections` is the session's ways in, which the `via` correction resolves
/// its LABEL against. The fold cannot do it — it has never
/// seen a connection set — so this is the one place a `via` becomes readable,
/// and the sum type it arrives in is what stops a UUID reaching the wire by
/// accident.
fn correction_body(correction: &Correction, connections: &[NetConnectionWire]) -> CorrectionBody {
    CorrectionBody {
        field: correction.field.as_str(),
        from: correction_side(correction.from.as_ref(), connections),
        to: correction_side(correction.to.as_ref(), connections),
        at: rfc3339(correction.at),
    }
}

/// One side of a correction as the console renders it.
///
/// `via_label` answers `None` only for `ViaDisplay::NotRecorded`, which
/// `resolve_via` never returns for a `Some(via)` — so a `via` correction that
/// EXISTS always renders words, and the unresolvable case renders the phrase
/// that names the fault rather than a blank or a UUID.
///
/// Resolved against the LIVE set, deliberately: this is the live console's
/// surface, not a historical read.
fn correction_side(
    value: Option<&CorrectionValue>,
    connections: &[NetConnectionWire],
) -> Option<String> {
    match value? {
        CorrectionValue::Text(text) => Some(text.clone()),
        CorrectionValue::Via(via) => via_label(&resolve_via(Some(via), connections)),
    }
}
