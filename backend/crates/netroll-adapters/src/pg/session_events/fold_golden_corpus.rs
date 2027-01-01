// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The frozen old-log corpus: stored-form session logs, each paired with the
//! projection the fold gave it after every event, captured once before the
//! fold's event model changed. A child of `session_events` because its stored
//! rows are read back through that module's private decoder.

use std::collections::BTreeSet;

use netroll_domain::check_in::StayingStatus;
use netroll_domain::event::{SessionEvent, SessionEventBody};
use netroll_domain::fold::{
    ControlState, Correction, CorrectionValue, FrequencyMove, RosterEntry, RosterOrderMode,
    SessionLifecycle, SessionState, StationOutcome, partition_worked_last, replay, roster_view,
    worked_in_any_round,
};
use netroll_domain::net::wire::via_of;
use netroll_domain::next_station::{NextStation, next_station};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::body_from;

const CORPUS: &str = include_str!("../../../tests/fixtures/fold_golden_corpus.json");

// The SHA-256 of the corpus file's bytes. Changing it means the old-log contract
// changed: every stored log would replay differently from how it did. That
// needs a ruling from Nick in the story that does it, never a regenerated file.
const CORPUS_SHA256: &str = "a9d05ea4a765db9ebc1b15d290c7825d95a714eca332812fb72a328e92cb476e";

// Held as a literal rather than derived from `SessionEventBody::kind`, which
// cannot enumerate itself; a fifteenth kind is added here by hand.
const KINDS: [&str; 14] = [
    "session.started",
    "frequency.changed",
    "checkin.added",
    "checkin.updated",
    "checkin.removed",
    "roster.reordered",
    "station.worked-set",
    "session.note-set",
    "roster.order-mode-set",
    "session.closed",
    "ncs.stalled",
    "ncs.resumed",
    "control.handed-off",
    "station.blocked",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredLog {
    case: String,
    events: Vec<StoredEvent>,
    expected: Vec<Value>,
}

// One `session_events` row as stored: `at` is `created_at` in epoch millis,
// which is the form the fold receives it in.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredEvent {
    seq: u64,
    at: u64,
    actor: Option<Uuid>,
    kind: String,
    payload: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Scenario {
    WorkedSetToAnotherStation,
    WorkedSetToNull,
    CursorReturnsToWorkedStationInManualOrder,
    CursorReturnsToWorkedStationInWorkedSinkOrder,
    SinkAfterWorkedSet,
    SinkAfterCheckIn,
    SinkWhenModeEnabled,
    RemovalOfWorkingEntry,
    WorkedSetAfterClose,
    WorkedSetToOffRosterId,
    WorkedSetRepeatsCursor,
    RemovalOfEntryOtherThanCursor,
    ReAddOfPresentId,
    ReorderOmittingAnEntry,
    ReorderNamingUnknownId,
    CloseWhileStalled,
    HandOffWhileActive,
    NameCorrected,
    LocationCorrected,
    OldUpdateOverNonDefaultStaying,
}

const SCENARIOS: [Scenario; 20] = [
    Scenario::WorkedSetToAnotherStation,
    Scenario::WorkedSetToNull,
    Scenario::CursorReturnsToWorkedStationInManualOrder,
    Scenario::CursorReturnsToWorkedStationInWorkedSinkOrder,
    Scenario::SinkAfterWorkedSet,
    Scenario::SinkAfterCheckIn,
    Scenario::SinkWhenModeEnabled,
    Scenario::RemovalOfWorkingEntry,
    Scenario::WorkedSetAfterClose,
    Scenario::WorkedSetToOffRosterId,
    Scenario::WorkedSetRepeatsCursor,
    Scenario::RemovalOfEntryOtherThanCursor,
    Scenario::ReAddOfPresentId,
    Scenario::ReorderOmittingAnEntry,
    Scenario::ReorderNamingUnknownId,
    Scenario::CloseWhileStalled,
    Scenario::HandOffWhileActive,
    Scenario::NameCorrected,
    Scenario::LocationCorrected,
    Scenario::OldUpdateOverNonDefaultStaying,
];

fn corpus() -> Vec<StoredLog> {
    serde_json::from_str(CORPUS).expect("the old-log corpus parses")
}

fn decoded(log: &StoredLog) -> Vec<SessionEvent> {
    log.events
        .iter()
        .map(|row| SessionEvent {
            seq: row.seq,
            actor_id: row.actor,
            at: row.at,
            body: body_from(&row.kind, row.payload.clone()).unwrap_or_else(|error| {
                panic!("{}: seq {} does not decode: {error}", log.case, row.seq)
            }),
        })
        .collect()
}

// THE seam every comparison goes through. Destructured with no `..` so a field
// a later fold adds cannot compile here until it is bound as "not in the
// pre-change fold"; a field it replaces is re-derived here, never in the JSON.
fn projection(state: &SessionState) -> Value {
    let SessionState {
        lifecycle,
        started_at,
        closed_at,
        connection_frequencies,
        frequency_moves,
        definition_id,
        definition_version,
        roster,
        // No stored log holds `roster.arranged`, so this is false on every log.
        arranged: _,
        // The arrangement's stale-check token, which the pre-change fold had no
        // field for. It moves on old logs' check-ins and reorders, but the
        // pinned JSON has nothing to compare it against.
        order_seq: _,
        working_check_in_id,
        net_note,
        roster_order_mode,
        active_ncs_account_id,
        // Frozen out, not forgotten: every golden log predates the field, so it
        // is `None` throughout, and a new key would rewrite every golden file.
        active_ncs_callsign: _,
        control_state,
        stalled_at,
        blocked_account_ids,
        // No stored log holds `round.started` (`KINDS` is the old-log list and
        // its test pins it), so this is 0 on every log here.
        rounds_started: _,
        // The stale-check token, which the pre-change fold had no field for, so
        // the pinned JSON has nothing to compare it against.
        roll_seq: _,
        last_seq,
    } = state;
    json!({
        "lifecycle": lifecycle_token(*lifecycle),
        "startedAt": started_at,
        "closedAt": closed_at,
        "connectionFrequencies": connection_frequencies
            .iter()
            .map(|(id, hz)| (id.to_string(), json!(hz)))
            .collect::<serde_json::Map<String, Value>>(),
        "frequencyMoves": frequency_moves.iter().map(move_projection).collect::<Vec<_>>(),
        "definitionId": definition_id.map(|id| id.to_string()),
        "definitionVersion": definition_version,
        "roster": roster.iter().map(entry_projection).collect::<Vec<_>>(),
        "workingCheckInId": working_check_in_id.map(|id| id.to_string()),
        "netNote": net_note.as_ref().map(|n| n.as_str()),
        "rosterOrderMode": roster_order_mode.as_str(),
        "activeNcsAccountId": active_ncs_account_id.map(|id| id.to_string()),
        "controlState": control_state.as_str(),
        "stalledAt": stalled_at,
        "blockedAccountIds": blocked_account_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "lastSeq": last_seq,
    })
}

fn lifecycle_token(lifecycle: SessionLifecycle) -> &'static str {
    match lifecycle {
        SessionLifecycle::Scheduled => "scheduled",
        SessionLifecycle::Live => "live",
        SessionLifecycle::Closed => "closed",
    }
}

fn move_projection(frequency_move: &FrequencyMove) -> Value {
    let FrequencyMove {
        seq,
        connection_id,
        operating_frequency_hz,
    } = frequency_move;
    json!({
        "seq": seq,
        "connectionId": connection_id.to_string(),
        "operatingFrequencyHz": operating_frequency_hz,
    })
}

fn entry_projection(entry: &RosterEntry) -> Value {
    let RosterEntry {
        check_in_id,
        callsign,
        added_at,
        added_by,
        added_seq,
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
        // The pre-change fold stored `worked`; these two derive the same value,
        // and the frozen projection keeps the one key it always had.
        outcome,
        outcome_history,
        version,
        via,
        relayed_by,
        // Frozen out, not forgotten: every golden log predates the field, so it
        // is `None` throughout, and a new key would rewrite every golden file.
        added_by_callsign: _,
        corrections,
    } = entry;
    json!({
        "checkInId": check_in_id.to_string(),
        "callsign": callsign.as_str(),
        "addedAt": added_at,
        "addedBy": added_by.map(|id| id.to_string()),
        "addedSeq": added_seq,
        "source": source.as_str(),
        "signalReport": signal_report.as_ref().map(|r| r.as_str()),
        "staying": staying.as_str(),
        "name": name.as_ref().map(|n| n.as_str()),
        "location": location.as_ref().map(|l| l.as_str()),
        "grid": grid.as_ref().map(|g| g.as_str()),
        "precedence": precedence.as_str(),
        "traffic": traffic.map(|t| t.get()),
        "notes": notes.as_ref().map(|n| n.as_str()),
        "publicNote": public_note.as_ref().map(|n| n.as_str()),
        "worked": worked_in_any_round(*outcome, outcome_history),
        "version": version,
        "via": via.as_ref().map(via_of),
        "relayedBy": relayed_by.as_ref().map(|c| c.as_str()),
        "corrections": corrections.iter().map(correction_projection).collect::<Vec<_>>(),
    })
}

fn correction_projection(correction: &Correction) -> Value {
    let Correction {
        field,
        from,
        to,
        at,
    } = correction;
    json!({
        "field": field.as_str(),
        "from": from.as_ref().map(correction_value_projection),
        "to": to.as_ref().map(correction_value_projection),
        "at": at,
    })
}

fn correction_value_projection(value: &CorrectionValue) -> Value {
    match value {
        CorrectionValue::Text(text) => json!({ "text": text }),
        CorrectionValue::Via(via) => json!({ "via": via_of(via) }),
    }
}

fn first_difference(expected: &Value, actual: &Value, path: &str) -> Option<String> {
    match (expected, actual) {
        (Value::Object(want), Value::Object(got)) => {
            let keys: BTreeSet<&String> = want.keys().chain(got.keys()).collect();
            keys.into_iter()
                .find_map(|key| match (want.get(key), got.get(key)) {
                    (Some(w), Some(g)) => first_difference(w, g, &format!("{path}.{key}")),
                    (w, g) => Some(format!("{path}.{key}: expected {w:?}, got {g:?}")),
                })
        }
        (Value::Array(want), Value::Array(got)) if want.len() == got.len() => want
            .iter()
            .zip(got)
            .enumerate()
            .find_map(|(index, (w, g))| first_difference(w, g, &format!("{path}[{index}]"))),
        _ if expected == actual => None,
        _ => Some(format!("{path}: expected {expected}, got {actual}")),
    }
}

// A worked-set on a closed session counts only as the after-close case, so that
// log cannot stand in for the live command path's scenarios.
fn worked_set_scenarios(prior: &SessionState, target: Option<Uuid>) -> Vec<Scenario> {
    if prior.lifecycle == SessionLifecycle::Closed {
        return vec![Scenario::WorkedSetAfterClose];
    }
    let entry = |id: Uuid| prior.roster.iter().find(|e| e.check_in_id == id);
    let cursor = prior.working_check_in_id;
    let mut found = Vec::new();
    match (target, cursor) {
        // Both unworked, so the move flips the left station and is not the
        // return-to-a-worked-station case below.
        (Some(target), Some(cursor))
            if target != cursor
                && entry(target).is_some_and(|e| !e.worked())
                && entry(cursor).is_some_and(|e| !e.worked()) =>
        {
            found.push(Scenario::WorkedSetToAnotherStation);
        }
        (Some(target), Some(cursor)) if target == cursor => {
            found.push(Scenario::WorkedSetRepeatsCursor);
        }
        (Some(target), _) if entry(target).is_none() => {
            found.push(Scenario::WorkedSetToOffRosterId);
        }
        // Only a clear that completes a station counts: clearing off a station
        // already worked changes nothing the fold projects.
        (None, Some(cursor)) if entry(cursor).is_some_and(|e| !e.worked()) => {
            found.push(Scenario::WorkedSetToNull);
        }
        _ => {}
    }
    if let Some(target) = target
        && cursor != Some(target)
        && entry(target).is_some_and(|e| e.worked())
    {
        found.push(match prior.roster_order_mode {
            RosterOrderMode::Manual => Scenario::CursorReturnsToWorkedStationInManualOrder,
            RosterOrderMode::WorkedSink => Scenario::CursorReturnsToWorkedStationInWorkedSinkOrder,
        });
    }
    found
}

fn scenarios_of(
    prior: &SessionState,
    previous: Option<&SessionEventBody>,
    row: &StoredEvent,
    event: &SessionEventBody,
) -> Vec<Scenario> {
    let entry = |id: &Uuid| prior.roster.iter().find(|e| e.check_in_id == *id);
    let mut found = Vec::new();
    match event {
        SessionEventBody::StationWorkedSet { check_in_id } => {
            found.extend(worked_set_scenarios(prior, *check_in_id));
        }
        SessionEventBody::RosterReordered { .. }
            if prior.roster_order_mode == RosterOrderMode::WorkedSink =>
        {
            match previous {
                Some(SessionEventBody::StationWorkedSet { .. }) => {
                    found.push(Scenario::SinkAfterWorkedSet);
                }
                Some(SessionEventBody::CheckinAdded { .. }) => {
                    found.push(Scenario::SinkAfterCheckIn);
                }
                Some(SessionEventBody::RosterOrderModeSet {
                    mode: RosterOrderMode::WorkedSink,
                }) => found.push(Scenario::SinkWhenModeEnabled),
                _ => {}
            }
        }
        SessionEventBody::RosterReordered { order } => {
            if order.iter().any(|id| entry(id).is_none()) {
                found.push(Scenario::ReorderNamingUnknownId);
            }
            if prior.roster.iter().any(|e| !order.contains(&e.check_in_id)) {
                found.push(Scenario::ReorderOmittingAnEntry);
            }
        }
        SessionEventBody::CheckinRemoved { check_in_id }
            if prior.working_check_in_id == Some(*check_in_id) =>
        {
            found.push(Scenario::RemovalOfWorkingEntry);
        }
        SessionEventBody::CheckinRemoved { check_in_id }
            if prior.working_check_in_id.is_some() && entry(check_in_id).is_some() =>
        {
            found.push(Scenario::RemovalOfEntryOtherThanCursor);
        }
        SessionEventBody::CheckinAdded { check_in_id, .. } if entry(check_in_id).is_some() => {
            found.push(Scenario::ReAddOfPresentId);
        }
        SessionEventBody::SessionClosed if prior.control_state == ControlState::Stalled => {
            found.push(Scenario::CloseWhileStalled);
        }
        SessionEventBody::ControlHandedOff { .. }
            if prior.lifecycle == SessionLifecycle::Live
                && prior.control_state == ControlState::Active =>
        {
            found.push(Scenario::HandOffWhileActive);
        }
        SessionEventBody::CheckinUpdated {
            check_in_id,
            name,
            location,
            ..
        } => {
            if let Some(edited) = entry(check_in_id) {
                if edited.name.is_some() && edited.name != *name {
                    found.push(Scenario::NameCorrected);
                }
                if edited.location.is_some() && edited.location != *location {
                    found.push(Scenario::LocationCorrected);
                }
                if omits_any(&row.payload, &["staying"])
                    && edited.staying != StayingStatus::default()
                {
                    found.push(Scenario::OldUpdateOverNonDefaultStaying);
                }
            }
        }
        _ => {}
    }
    found
}

fn omits_any(payload: &Value, keys: &[&str]) -> bool {
    payload
        .as_object()
        .is_some_and(|object| keys.iter().any(|key| !object.contains_key(*key)))
}

fn corrections_on(state: &SessionState, id: Uuid) -> usize {
    state
        .roster
        .iter()
        .find(|e| e.check_in_id == id)
        .map_or(0, |e| e.corrections.len())
}

#[test]
fn the_corpus_reaches_every_ruled_scenario() {
    let mut seen: BTreeSet<Scenario> = BTreeSet::new();
    for log in corpus() {
        let events = decoded(&log);
        for (index, (row, event)) in log.events.iter().zip(&events).enumerate() {
            let prior = replay(&events[..index], 0);
            let previous = index.checked_sub(1).map(|p| &events[p].body);
            seen.extend(scenarios_of(&prior, previous, row, &event.body));
        }
    }
    let missing: Vec<Scenario> = SCENARIOS
        .into_iter()
        .filter(|scenario| !seen.contains(scenario))
        .collect();
    assert!(missing.is_empty(), "no stored log reaches {missing:?}");
}

// The events after which the command boundary used to re-sink a worked-sink
// roster in the same transaction; nothing else in an old log is followed by a
// sink.
fn triggers_a_sink(after: &SessionState, event: &SessionEventBody) -> bool {
    after.lifecycle == SessionLifecycle::Live
        && after.roster_order_mode == RosterOrderMode::WorkedSink
        && matches!(
            event,
            SessionEventBody::StationWorkedSet { .. }
                | SessionEventBody::CheckinAdded { .. }
                | SessionEventBody::RosterOrderModeSet { .. }
        )
}

#[test]
fn every_worked_sink_reorder_is_the_partition_the_command_boundary_emitted() {
    let mut sinks_checked = 0usize;
    let mut no_ops_checked = 0usize;
    let mut disagreements: Vec<String> = Vec::new();
    for log in corpus() {
        let events = decoded(&log);
        let mut checked_reorders: BTreeSet<usize> = BTreeSet::new();
        for (index, event) in events.iter().enumerate() {
            let after = replay(&events[..=index], 0);
            if !triggers_a_sink(&after, &event.body) {
                continue;
            }
            let current: Vec<Uuid> = after.roster.iter().map(|e| e.check_in_id).collect();
            let partition =
                partition_worked_last(&after.roster, after.working_check_in_id, &current);
            let stored = match events.get(index + 1).map(|next| &next.body) {
                Some(SessionEventBody::RosterReordered { order }) => {
                    checked_reorders.insert(index + 1);
                    sinks_checked += 1;
                    order.clone()
                }
                _ => {
                    no_ops_checked += 1;
                    current
                }
            };
            if stored != partition {
                disagreements.push(format!(
                    "{}: seq {}: stored {stored:?}, the partition is {partition:?}",
                    log.case, event.seq
                ));
            }
        }
        for (index, event) in events.iter().enumerate() {
            let sunk = matches!(event.body, SessionEventBody::RosterReordered { .. })
                && replay(&events[..index], 0).roster_order_mode == RosterOrderMode::WorkedSink;
            if sunk && !checked_reorders.contains(&index) {
                disagreements.push(format!(
                    "{}: seq {}: a worked-sink reorder no trigger explains",
                    log.case, event.seq
                ));
            }
        }
    }
    assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
    assert!(sinks_checked > 0, "no worked-sink reorder was checked");
    assert!(no_ops_checked > 0, "no worked-sink no-op was checked");
}

// A trigger whose sink the next event records is mid-transaction: no reader
// ever saw the state between the two, and there the view is already sunk while
// the stored order is not yet. Every other seq is a commit boundary.
fn is_mid_transaction(events: &[SessionEvent], index: usize, after: &SessionState) -> bool {
    triggers_a_sink(after, &events[index].body)
        && matches!(
            events.get(index + 1).map(|next| &next.body),
            Some(SessionEventBody::RosterReordered { .. })
        )
}

#[test]
fn the_view_of_every_old_log_is_its_recorded_order_at_every_commit() {
    let mut boundaries_checked = 0usize;
    let mut sunk_boundaries_checked = 0usize;
    let mut cursor_on_worked_checked = 0usize;
    let mut disagreements: Vec<String> = Vec::new();
    for log in corpus() {
        let events = decoded(&log);
        for index in 0..events.len() {
            let after = replay(&events[..=index], 0);
            if is_mid_transaction(&events, index, &after) {
                continue;
            }
            boundaries_checked += 1;
            if after.lifecycle == SessionLifecycle::Live
                && after.roster_order_mode == RosterOrderMode::WorkedSink
            {
                let worked = |entry: &RosterEntry| entry.outcome == Some(StationOutcome::Worked);
                let cursor_is_worked = after
                    .roster
                    .iter()
                    .any(|e| Some(e.check_in_id) == after.working_check_in_id && worked(e));
                if after
                    .roster
                    .iter()
                    .any(|e| Some(e.check_in_id) != after.working_check_in_id && worked(e))
                {
                    sunk_boundaries_checked += 1;
                }
                // Reach only. In this frozen corpus the one worked cursor entry
                // is already last in the waiting group, adjacent to the worked
                // block, so dropping the exemption yields the same order and this
                // test stays green; the partition check above guards the
                // exemption on old logs, the domain tests and the parity corpus
                // on new ones.
                if cursor_is_worked {
                    cursor_on_worked_checked += 1;
                }
            }
            let view: Vec<Uuid> = roster_view(&after).iter().map(|e| e.check_in_id).collect();
            let stored: Vec<Uuid> = after.roster.iter().map(|e| e.check_in_id).collect();
            if view != stored {
                disagreements.push(format!(
                    "{}: seq {}: stored {stored:?}, the view is {view:?}",
                    log.case, events[index].seq
                ));
            }
        }
    }
    assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
    assert!(boundaries_checked > 0, "no commit boundary was checked");
    assert!(
        sunk_boundaries_checked > 0,
        "no live worked-sink boundary with a worked station was checked"
    );
    assert!(
        cursor_on_worked_checked > 0,
        "no boundary with the cursor on a worked station was checked"
    );
}

#[test]
fn the_corpus_replays_every_kind_and_the_historical_payload_shapes() {
    let mut kinds: BTreeSet<&str> = BTreeSet::new();
    let mut field_less_add = false;
    let mut field_less_update = false;
    let mut derived_correction = false;
    let logs = corpus();
    for log in &logs {
        let events = decoded(log);
        for (index, (row, event)) in log.events.iter().zip(&events).enumerate() {
            kinds.insert(event.body.kind());
            match &event.body {
                SessionEventBody::CheckinAdded { .. } => {
                    field_less_add |= omits_any(&row.payload, &["staying", "source"]);
                }
                SessionEventBody::CheckinUpdated { check_in_id, .. } => {
                    field_less_update |= omits_any(&row.payload, &["staying", "precedence"]);
                    let before = corrections_on(&replay(&events[..index], 0), *check_in_id);
                    let after = corrections_on(&replay(&events[..=index], 0), *check_in_id);
                    derived_correction |= after > before;
                }
                _ => {}
            }
        }
    }
    assert_eq!(kinds, BTreeSet::from(KINDS), "the kinds the corpus replays");
    assert!(field_less_add, "no checkin.added predates staying/source");
    assert!(
        field_less_update,
        "no checkin.updated predates staying/precedence"
    );
    assert!(
        derived_correction,
        "no checkin.updated derives a correction"
    );
}

#[test]
fn every_stored_log_replays_to_the_projection_the_pre_change_fold_gave_it() {
    let logs = corpus();
    let mut logs_compared = 0usize;
    let mut events_compared = 0usize;
    let mut divergences: Vec<String> = Vec::new();
    for log in &logs {
        assert_eq!(
            log.expected.len(),
            log.events.len(),
            "{}: one expected projection per stored event",
            log.case
        );
        let events = decoded(log);
        for (index, expected) in log.expected.iter().enumerate() {
            let actual = projection(&replay(&events[..=index], 0));
            if let Some(path) = first_difference(expected, &actual, "$") {
                divergences.push(format!(
                    "{}: seq {}: first difference at {path}",
                    log.case, log.events[index].seq
                ));
            }
            events_compared += 1;
        }
        logs_compared += 1;
    }
    assert!(divergences.is_empty(), "{}", divergences.join("\n"));
    let stored_events: usize = logs.iter().map(|log| log.events.len()).sum();
    assert!(logs_compared > 0, "the corpus compared no logs");
    assert_eq!(logs_compared, logs.len());
    assert!(events_compared > 0, "the corpus compared no events");
    assert_eq!(events_compared, stored_events);
}

#[test]
fn next_station_answers_every_state_of_every_old_log_with_a_callable_station_or_none() {
    let mut stations = 0usize;
    let mut violations: Vec<String> = Vec::new();
    for log in corpus() {
        let events = decoded(&log);
        for index in 0..events.len() {
            let state = replay(&events[..=index], 0);
            let NextStation::Station(next) = next_station(&state) else {
                continue;
            };
            stations += 1;
            let on_roster = state.roster.iter().any(|e| e.check_in_id == next);
            if !on_roster || state.working_check_in_id == Some(next) {
                violations.push(format!(
                    "{}: seq {}: next {next} is off the roster or the cursor",
                    log.case, events[index].seq
                ));
            }
        }
    }
    assert!(violations.is_empty(), "{}", violations.join("\n"));
    assert!(stations > 0, "no old-log state had a next station");
}

#[test]
fn the_corpus_bytes_match_the_pinned_digest() {
    let digest: String = Sha256::digest(CORPUS.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(digest, CORPUS_SHA256, "the old-log corpus was rewritten");
}
