// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Writes what the browser's fold is checked against: every event kind, and logs
//! serialized through `WireEvent::from_event` with the server's projection after
//! each event. A child of `protocol` so the corpus goes through the real wire
//! serializer rather than a copy of it. A stale file is rewritten, then reds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use netroll_domain::callsign::{Callsign, parse_callsign};
use netroll_domain::check_in::{
    CheckInSource, EnrichmentSource, Precedence, StayingStatus, parse_location, parse_name,
    parse_note, parse_signal_report, parse_traffic_count,
};
use netroll_domain::event::{SessionEvent, SessionEventBody};
use netroll_domain::fold::{
    ControlState, Correction, CorrectionField, CorrectionValue, RosterEntry, RosterOrderMode,
    SessionLifecycle, SessionState, StationOutcome, fold, roster_view,
};
use netroll_domain::net::connection::Via;
use netroll_domain::net::wire::{NetConnectionWire, via_of};
use netroll_domain::profile::parse_grid;
use serde_json::{Value, json};
use uuid::Uuid;

use netroll_adapters::pg::session_events::{outcome_history_wire, outcome_wire};

use super::WireEvent;
use crate::http::rfc3339;

// Bumped by hand with a new variant's arm in `ordinal`, which cannot compile
// with an ordinal at or past it; the samples must then cover the new ordinal.
const VARIANT_COUNT: usize = 19;

// The same tie for `CorrectionField`, whose every token the corpus must derive.
const CORRECTION_FIELD_COUNT: usize = 10;

const fn below<const N: usize, const COUNT: usize>() -> usize {
    const { assert!(N < COUNT, "bump the count beside the enum that grew") };
    N
}

// The kinds the browser folds as an advancing no-op on purpose; vitest holds the
// same declaration. `station.blocked` feeds only the server-enforced blocklist.
const DECLARED_NO_OP_KINDS: [&str; 1] = ["station.blocked"];

// Exhaustive and wildcard-free: a new variant does not compile until it has an
// arm here, and the arm's ordinal does not compile until VARIANT_COUNT moves.
fn ordinal(body: &SessionEventBody) -> usize {
    match body {
        SessionEventBody::SessionStarted { .. } => below::<0, VARIANT_COUNT>(),
        SessionEventBody::FrequencyChanged { .. } => below::<1, VARIANT_COUNT>(),
        SessionEventBody::CheckinAdded { .. } => below::<2, VARIANT_COUNT>(),
        SessionEventBody::CheckinUpdated { .. } => below::<3, VARIANT_COUNT>(),
        SessionEventBody::CheckinRemoved { .. } => below::<4, VARIANT_COUNT>(),
        SessionEventBody::RosterReordered { .. } => below::<5, VARIANT_COUNT>(),
        SessionEventBody::StationWorkedSet { .. } => below::<6, VARIANT_COUNT>(),
        SessionEventBody::SessionNoteSet { .. } => below::<7, VARIANT_COUNT>(),
        SessionEventBody::RosterOrderModeSet { .. } => below::<8, VARIANT_COUNT>(),
        SessionEventBody::SessionClosed => below::<9, VARIANT_COUNT>(),
        SessionEventBody::NcsStalled => below::<10, VARIANT_COUNT>(),
        SessionEventBody::NcsResumed => below::<11, VARIANT_COUNT>(),
        SessionEventBody::ControlHandedOff { .. } => below::<12, VARIANT_COUNT>(),
        SessionEventBody::StationBlocked { .. } => below::<13, VARIANT_COUNT>(),
        SessionEventBody::StationOutcomeSet { .. } => below::<14, VARIANT_COUNT>(),
        SessionEventBody::CursorMoved { .. } => below::<15, VARIANT_COUNT>(),
        SessionEventBody::RoundStarted { .. } => below::<16, VARIANT_COUNT>(),
        SessionEventBody::RosterArranged { .. } => below::<17, VARIANT_COUNT>(),
        SessionEventBody::CheckinEnriched { .. } => below::<18, VARIANT_COUNT>(),
    }
}

fn one_sample_per_variant() -> Vec<SessionEventBody> {
    let id = Uuid::from_u128(1);
    vec![
        SessionEventBody::SessionStarted {
            ncs_callsign: Some(parse_callsign("W1AW").expect("valid callsign")),
            definition_id: id,
            definition_version: 1,
        },
        SessionEventBody::FrequencyChanged {
            connection_id: id,
            operating_frequency_hz: 7_200_000,
        },
        SessionEventBody::CheckinAdded {
            check_in_id: id,
            callsign: parse_callsign("W1AW").expect("valid callsign"),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: Some(parse_callsign("K1LOG").expect("valid callsign")),
        },
        SessionEventBody::CheckinUpdated {
            check_in_id: id,
            callsign: parse_callsign("W1AW").expect("valid callsign"),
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
        },
        SessionEventBody::CheckinRemoved { check_in_id: id },
        SessionEventBody::RosterReordered { order: vec![id] },
        SessionEventBody::StationWorkedSet {
            check_in_id: Some(id),
        },
        SessionEventBody::SessionNoteSet { note: None },
        SessionEventBody::RosterOrderModeSet {
            mode: RosterOrderMode::WorkedSink,
        },
        SessionEventBody::SessionClosed,
        SessionEventBody::NcsStalled,
        SessionEventBody::NcsResumed,
        SessionEventBody::ControlHandedOff {
            new_ncs_callsign: Some(parse_callsign("N1CCK").expect("valid callsign")),
            new_ncs_account_id: id,
        },
        SessionEventBody::StationBlocked { account_id: id },
        SessionEventBody::StationOutcomeSet {
            check_in_id: id,
            outcome: Some(StationOutcome::Worked),
        },
        SessionEventBody::CursorMoved {
            check_in_id: Some(id),
        },
        SessionEventBody::RoundStarted { round: 2 },
        SessionEventBody::RosterArranged {
            order: vec![id],
            arranged: true,
        },
        SessionEventBody::CheckinEnriched {
            check_in_id: id,
            name: None,
            location: None,
            grid: None,
            source: EnrichmentSource::Hamcall,
        },
    ]
}

// The tokens come from `kind()`, never from a second spelling here.
fn kind_list() -> Vec<&'static str> {
    let mut samples = one_sample_per_variant();
    samples.sort_by_key(ordinal);
    let ordinals: Vec<usize> = samples.iter().map(ordinal).collect();
    assert_eq!(
        ordinals,
        (0..VARIANT_COUNT).collect::<Vec<_>>(),
        "every SessionEventBody variant needs exactly one sample"
    );
    samples.iter().map(SessionEventBody::kind).collect()
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

// Rewrites before failing so one red run leaves the reviewed diff in the tree;
// there is no switch to forget, and CI's disposable checkout changes nothing.
fn assert_fresh(path: &Path, rendered: &str) {
    let on_disk = match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("{} could not be read: {error}", path.display()),
    };
    if on_disk.as_deref() == Some(rendered.as_bytes()) {
        return;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("the fixtures directory is creatable");
    }
    std::fs::write(path, rendered).expect("the fixture is writable");
    panic!(
        "{} was stale or missing and has been regenerated; review the diff and re-run",
        path.display()
    );
}

fn render(value: &impl serde::Serialize) -> String {
    let mut rendered = serde_json::to_string_pretty(value).expect("the fixture serializes");
    rendered.push('\n');
    rendered
}

#[test]
fn the_kind_list_is_one_token_per_variant_without_duplicates() {
    let kinds = kind_list();
    let distinct: BTreeSet<&str> = kinds.iter().copied().collect();
    assert_eq!(distinct.len(), kinds.len(), "a kind token is spelled twice");
    assert_eq!(kinds.len(), VARIANT_COUNT);
}

#[test]
fn the_checked_in_kind_list_is_the_one_the_enum_generates() {
    assert_fresh(&fixture("session_event_kinds.json"), &render(&kind_list()));
}

fn correction_field_ordinal(field: CorrectionField) -> usize {
    match field {
        CorrectionField::Callsign => below::<0, CORRECTION_FIELD_COUNT>(),
        CorrectionField::Name => below::<1, CORRECTION_FIELD_COUNT>(),
        CorrectionField::Location => below::<2, CORRECTION_FIELD_COUNT>(),
        CorrectionField::Grid => below::<3, CORRECTION_FIELD_COUNT>(),
        CorrectionField::SignalReport => below::<4, CORRECTION_FIELD_COUNT>(),
        CorrectionField::Staying => below::<5, CORRECTION_FIELD_COUNT>(),
        CorrectionField::Precedence => below::<6, CORRECTION_FIELD_COUNT>(),
        CorrectionField::Traffic => below::<7, CORRECTION_FIELD_COUNT>(),
        CorrectionField::Via => below::<8, CORRECTION_FIELD_COUNT>(),
        CorrectionField::RelayedBy => below::<9, CORRECTION_FIELD_COUNT>(),
    }
}

// One input log: the snapshot's connections the browser seeds from, then the
// events in delivery order, duplicates included.
struct Log {
    case: &'static str,
    connections: Vec<NetConnectionWire>,
    events: Vec<SessionEvent>,
}

const NCS: Uuid = Uuid::from_u128(0xa1);
const SECOND_NCS: Uuid = Uuid::from_u128(0xa2);
const THIRD_NCS: Uuid = Uuid::from_u128(0xa3);
const PARTICIPANT: Uuid = Uuid::from_u128(0xb1);
const DEFINITION: Uuid = Uuid::from_u128(0xd1);
const REPEATER: Uuid = Uuid::from_u128(0xc1);
const ECHOLINK: Uuid = Uuid::from_u128(0xc2);
const UNSEEDED: Uuid = Uuid::from_u128(0xc9);
const STATION_1: Uuid = Uuid::from_u128(0x51);
const STATION_2: Uuid = Uuid::from_u128(0x52);
const STATION_3: Uuid = Uuid::from_u128(0x53);
const STATION_4: Uuid = Uuid::from_u128(0x54);
const OFF_ROSTER: Uuid = Uuid::from_u128(0x5f);

// Odd milliseconds, so the RFC 3339 strings carry a fraction on both sides.
fn at(seq: u64) -> u64 {
    1_760_000_000_000 + seq * 60_000 + 250
}

fn event(seq: u64, actor: Option<Uuid>, body: SessionEventBody) -> SessionEvent {
    SessionEvent {
        seq,
        actor_id: actor,
        at: at(seq),
        body,
    }
}

// The worked-sink permutation the command boundary used to append at the next
// seq, inside the trigger's transaction, so it carries the trigger's `at`. Old
// logs still carry these; no command writes one now.
fn sink(trigger_seq: u64, order: &[Uuid]) -> SessionEvent {
    SessionEvent {
        seq: trigger_seq + 1,
        actor_id: Some(NCS),
        at: at(trigger_seq),
        body: SessionEventBody::RosterReordered {
            order: order.to_vec(),
        },
    }
}

fn call(text: &str) -> Callsign {
    parse_callsign(text).expect("valid callsign")
}

fn seed() -> Vec<NetConnectionWire> {
    vec![
        NetConnectionWire {
            id: REPEATER,
            position: 0,
            kind: "repeater".to_owned(),
            planned_frequency_hz: Some(146_520_000),
            band: Some("2m".to_owned()),
            mode: Some("fm".to_owned()),
            repeater_offset_hz: Some(600_000),
            tone_mode: Some("ctcss".to_owned()),
            tone_value: Some("100.0".to_owned()),
            node: None,
            reflector: None,
            network: None,
            talkgroup: None,
            label: None,
            detail: None,
        },
        NetConnectionWire {
            id: ECHOLINK,
            position: 1,
            kind: "echolink".to_owned(),
            planned_frequency_hz: None,
            band: None,
            mode: None,
            repeater_offset_hz: None,
            tone_mode: None,
            tone_value: None,
            node: Some("123456".to_owned()),
            reflector: None,
            network: None,
            talkgroup: None,
            label: None,
            detail: None,
        },
    ]
}

fn started(seq: u64) -> SessionEvent {
    event(
        seq,
        Some(NCS),
        SessionEventBody::SessionStarted {
            ncs_callsign: None,
            definition_id: DEFINITION,
            definition_version: 3,
        },
    )
}

fn bare_add(seq: u64, check_in_id: Uuid, callsign: &str) -> SessionEvent {
    event(
        seq,
        Some(NCS),
        SessionEventBody::CheckinAdded {
            check_in_id,
            callsign: call(callsign),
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

fn worked_set(seq: u64, check_in_id: Option<Uuid>) -> SessionEvent {
    event(
        seq,
        Some(NCS),
        SessionEventBody::StationWorkedSet { check_in_id },
    )
}

fn cursor_log() -> Log {
    let full_add = event(
        2,
        Some(PARTICIPANT),
        SessionEventBody::CheckinAdded {
            check_in_id: STATION_1,
            callsign: call("W1AW"),
            client_event_id: Some(Uuid::from_u128(0xe1)),
            signal_report: parse_signal_report("59").expect("valid report"),
            staying: StayingStatus::StayingForComments,
            name: parse_name("Hiram").expect("valid name"),
            location: parse_location("Newington, CT").expect("valid location"),
            grid: Some(parse_grid("FN31pr").expect("valid grid")),
            source: CheckInSource::SelfService,
            via: Some(Via::Connection(REPEATER)),
            relayed_by: Some(call("K1ABC")),
            added_by_callsign: Some(call("K1LOG")),
        },
    );
    let unlisted_add = event(
        4,
        Some(NCS),
        SessionEventBody::CheckinAdded {
            check_in_id: STATION_3,
            callsign: call("N1XYZ"),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: Some(Via::Unlisted("Phone patch".to_owned())),
            relayed_by: None,
            added_by_callsign: None,
        },
    );
    let re_add = bare_add(14, STATION_1, "K9ZZZ");
    Log {
        case: "the working cursor moves, repeats, misses, clears, survives removals and a \
               re-add, and is set again after close",
        connections: seed(),
        events: vec![
            started(1),
            full_add,
            bare_add(3, STATION_2, "W2AAA"),
            unlisted_add,
            worked_set(5, Some(STATION_1)),
            worked_set(6, Some(STATION_2)),
            worked_set(7, Some(STATION_2)),
            worked_set(8, Some(OFF_ROSTER)),
            worked_set(9, None),
            worked_set(10, Some(STATION_3)),
            event(
                11,
                Some(NCS),
                SessionEventBody::CheckinRemoved {
                    check_in_id: STATION_3,
                },
            ),
            worked_set(12, Some(STATION_1)),
            event(
                13,
                Some(NCS),
                SessionEventBody::CheckinRemoved {
                    check_in_id: STATION_2,
                },
            ),
            re_add.clone(),
            // Catch-up and live frames overlap, so a delivered event can arrive twice.
            re_add,
            event(15, Some(NCS), SessionEventBody::SessionClosed),
            worked_set(16, Some(STATION_1)),
        ],
    }
}

#[allow(clippy::too_many_arguments)]
fn update(
    seq: u64,
    check_in_id: Uuid,
    callsign: &str,
    name: &str,
    traffic: Option<i64>,
    notes: (&str, &str),
    via: Option<Via>,
    relayed_by: Option<&str>,
) -> SessionEvent {
    event(
        seq,
        Some(NCS),
        SessionEventBody::CheckinUpdated {
            check_in_id,
            callsign: call(callsign),
            name: parse_name(name).expect("valid name"),
            location: parse_location("Cambridge").expect("valid location"),
            grid: Some(parse_grid("FN42ai").expect("valid grid")),
            signal_report: parse_signal_report("59").expect("valid report"),
            staying: StayingStatus::StayingForComments,
            precedence: Precedence::Priority,
            traffic: parse_traffic_count(traffic).expect("valid traffic"),
            notes: parse_note(notes.0).expect("valid note"),
            public_note: parse_note(notes.1).expect("valid note"),
            via,
            relayed_by: relayed_by.map(call),
        },
    )
}

fn corrections_log() -> Log {
    let add = event(
        2,
        Some(NCS),
        SessionEventBody::CheckinAdded {
            check_in_id: STATION_1,
            callsign: call("W1BOB"),
            client_event_id: None,
            signal_report: parse_signal_report("57").expect("valid report"),
            staying: StayingStatus::InAndOut,
            name: parse_name("Bob").expect("valid name"),
            location: parse_location("Boston").expect("valid location"),
            grid: Some(parse_grid("FN42").expect("valid grid")),
            source: CheckInSource::Staff,
            via: Some(Via::Connection(REPEATER)),
            relayed_by: None,
            added_by_callsign: None,
        },
    );
    let moved = |seq: u64, connection_id: Uuid, hz: i64| {
        event(
            seq,
            Some(NCS),
            SessionEventBody::FrequencyChanged {
                connection_id,
                operating_frequency_hz: hz,
            },
        )
    };
    let echolink = Some(Via::Connection(ECHOLINK));
    Log {
        case: "an edit derives every correction field, clears a via, replaces both notes \
               without a correction, misses an absent id, and edits after a QSY",
        connections: seed(),
        events: vec![
            started(1),
            add,
            moved(3, REPEATER, 146_940_000),
            moved(4, UNSEEDED, 7_200_000),
            update(
                5,
                STATION_1,
                "K1BOB",
                "Robert",
                Some(2),
                ("", ""),
                echolink,
                Some("K1ABC"),
            ),
            update(
                6,
                STATION_1,
                "K1BOB",
                "Robert",
                Some(2),
                ("", ""),
                None,
                Some("K1ABC"),
            ),
            update(
                7,
                STATION_1,
                "K1BOB",
                "Robert",
                Some(2),
                ("Mobile tonight", "Welcome back"),
                None,
                Some("K1ABC"),
            ),
            update(8, OFF_ROSTER, "K1BOB", "Robert", None, ("", ""), None, None),
            moved(9, REPEATER, 147_120_000),
            update(
                10,
                STATION_1,
                "K1BOB",
                "",
                None,
                ("Mobile tonight", ""),
                Some(Via::Unlisted("Simplex 146.55".to_owned())),
                None,
            ),
        ],
    }
}

fn control_log() -> Log {
    let system = |seq: u64, body: SessionEventBody| event(seq, None, body);
    let self_add = event(
        9,
        Some(PARTICIPANT),
        SessionEventBody::CheckinAdded {
            check_in_id: STATION_4,
            callsign: call("KC1TRL"),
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
    );
    let blocked = |seq: u64| {
        event(
            seq,
            Some(SECOND_NCS),
            SessionEventBody::StationBlocked {
                account_id: PARTICIPANT,
            },
        )
    };
    Log {
        case: "control stalls and resumes, is claimed while stalled, is handed off, carries \
               a net note, blocks a station twice, and closes while stalled",
        connections: seed(),
        events: vec![
            event(
                1,
                Some(NCS),
                SessionEventBody::SessionStarted {
                    ncs_callsign: Some(call("W1AW")),
                    definition_id: DEFINITION,
                    definition_version: 3,
                },
            ),
            system(2, SessionEventBody::NcsStalled),
            system(3, SessionEventBody::NcsResumed),
            system(4, SessionEventBody::NcsStalled),
            event(
                5,
                Some(SECOND_NCS),
                SessionEventBody::ControlHandedOff {
                    new_ncs_callsign: Some(call("K2SEC")),
                    new_ncs_account_id: SECOND_NCS,
                },
            ),
            event(
                6,
                Some(SECOND_NCS),
                SessionEventBody::ControlHandedOff {
                    new_ncs_callsign: Some(call("K3THR")),
                    new_ncs_account_id: THIRD_NCS,
                },
            ),
            event(
                7,
                Some(THIRD_NCS),
                SessionEventBody::SessionNoteSet {
                    note: parse_note("Running long tonight").expect("valid note"),
                },
            ),
            event(
                8,
                Some(THIRD_NCS),
                SessionEventBody::SessionNoteSet { note: None },
            ),
            self_add,
            blocked(10),
            event(
                11,
                Some(SECOND_NCS),
                SessionEventBody::CheckinRemoved {
                    check_in_id: STATION_4,
                },
            ),
            blocked(12),
            system(13, SessionEventBody::NcsStalled),
            event(14, Some(THIRD_NCS), SessionEventBody::SessionClosed),
        ],
    }
}

fn ordering_log() -> Log {
    let mode = |seq: u64, mode: RosterOrderMode| {
        event(
            seq,
            Some(NCS),
            SessionEventBody::RosterOrderModeSet { mode },
        )
    };
    let reorder = |seq: u64, order: &[Uuid]| {
        event(
            seq,
            Some(NCS),
            SessionEventBody::RosterReordered {
                order: order.to_vec(),
            },
        )
    };
    Log {
        case: "worked-sink sinks a worked station, then manual reorders omit an entry and \
               name an unknown id",
        connections: seed(),
        events: vec![
            started(1),
            bare_add(2, STATION_1, "W1AAA"),
            bare_add(3, STATION_2, "W2BBB"),
            bare_add(4, STATION_3, "W3CCC"),
            mode(5, RosterOrderMode::WorkedSink),
            sink(5, &[STATION_1, STATION_2, STATION_3]),
            worked_set(7, Some(STATION_1)),
            sink(7, &[STATION_1, STATION_2, STATION_3]),
            worked_set(9, Some(STATION_2)),
            sink(9, &[STATION_2, STATION_3, STATION_1]),
            mode(11, RosterOrderMode::Manual),
            reorder(12, &[STATION_3]),
            reorder(13, &[OFF_ROSTER, STATION_1, STATION_2]),
        ],
    }
}

fn outcome_set(seq: u64, check_in_id: Uuid, outcome: Option<StationOutcome>) -> SessionEvent {
    event(
        seq,
        Some(NCS),
        SessionEventBody::StationOutcomeSet {
            check_in_id,
            outcome,
        },
    )
}

fn cursor_moved(seq: u64, check_in_id: Option<Uuid>) -> SessionEvent {
    event(
        seq,
        Some(NCS),
        SessionEventBody::CursorMoved { check_in_id },
    )
}

// No worked-sink permutation follows these kinds: no command ever appended one
// after them.
fn roll_call_log() -> Log {
    Log {
        case: "the cursor moves without marking, outcomes are set and overwritten, a \
               worked-set records a no-answer as worked, and both kinds fold after close",
        connections: seed(),
        events: vec![
            started(1),
            bare_add(2, STATION_1, "W1AAA"),
            bare_add(3, STATION_2, "W2BBB"),
            bare_add(4, STATION_3, "W3CCC"),
            cursor_moved(5, Some(STATION_1)),
            cursor_moved(6, Some(STATION_2)),
            outcome_set(7, STATION_2, Some(StationOutcome::NoAnswer { attempts: 1 })),
            outcome_set(8, STATION_2, Some(StationOutcome::NoAnswer { attempts: 2 })),
            worked_set(9, Some(STATION_3)),
            outcome_set(10, STATION_1, Some(StationOutcome::Worked)),
            outcome_set(11, STATION_1, None),
            outcome_set(12, OFF_ROSTER, Some(StationOutcome::Worked)),
            cursor_moved(13, Some(OFF_ROSTER)),
            cursor_moved(14, None),
            event(15, Some(NCS), SessionEventBody::SessionClosed),
            outcome_set(
                16,
                STATION_3,
                Some(StationOutcome::NoAnswer { attempts: 1 }),
            ),
            cursor_moved(17, Some(STATION_1)),
        ],
    }
}

fn round_started(seq: u64, round: u32) -> SessionEvent {
    event(seq, Some(NCS), SessionEventBody::RoundStarted { round })
}

// As with the roll-call log, no worked-sink permutation follows anything here.
fn rounds_log() -> Log {
    Log {
        case: "rounds start over every outcome and clear the cursor, a repeat and a skip are \
               ignored, a late arrival starts with no history, history grows over two rounds, \
               and a round starts after close",
        connections: seed(),
        events: vec![
            started(1),
            bare_add(2, STATION_1, "W1AAA"),
            bare_add(3, STATION_2, "W2BBB"),
            bare_add(4, STATION_3, "W3CCC"),
            outcome_set(5, STATION_1, Some(StationOutcome::Worked)),
            outcome_set(6, STATION_2, Some(StationOutcome::NoAnswer { attempts: 1 })),
            outcome_set(7, STATION_2, None),
            outcome_set(8, STATION_2, Some(StationOutcome::NoAnswer { attempts: 2 })),
            cursor_moved(9, Some(STATION_3)),
            round_started(10, 2),
            outcome_set(11, STATION_2, Some(StationOutcome::Worked)),
            round_started(12, 2),
            round_started(13, 4),
            bare_add(14, STATION_4, "N1NEW"),
            cursor_moved(15, Some(STATION_1)),
            worked_set(16, Some(STATION_3)),
            outcome_set(
                17,
                STATION_3,
                Some(StationOutcome::NoAnswer { attempts: 1 }),
            ),
            outcome_set(18, STATION_2, None),
            round_started(19, 3),
            event(20, Some(NCS), SessionEventBody::SessionClosed),
            round_started(21, 4),
        ],
    }
}

// Worked-sink with no recorded permutation at all: every sink here is the view's.
fn worked_sink_view_log() -> Log {
    let worked = Some(StationOutcome::Worked);
    let no_answer = Some(StationOutcome::NoAnswer { attempts: 1 });
    Log {
        case: "worked-sink sinks in the view with no recorded reorder, a no-answer after a \
               worked round stays waiting, a new round restores the base order, the cursor \
               keeps a re-worked station waiting, and close shows the base order",
        connections: seed(),
        events: vec![
            started(1),
            bare_add(2, STATION_1, "W1AAA"),
            bare_add(3, STATION_2, "W2BBB"),
            bare_add(4, STATION_3, "W3CCC"),
            bare_add(5, STATION_4, "N4DDD"),
            event(
                6,
                Some(NCS),
                SessionEventBody::RosterOrderModeSet {
                    mode: RosterOrderMode::WorkedSink,
                },
            ),
            cursor_moved(7, Some(STATION_1)),
            outcome_set(8, STATION_1, worked),
            cursor_moved(9, Some(STATION_2)),
            outcome_set(10, STATION_2, no_answer),
            cursor_moved(11, Some(STATION_3)),
            outcome_set(12, STATION_3, worked),
            cursor_moved(13, None),
            round_started(14, 2),
            cursor_moved(15, Some(STATION_1)),
            outcome_set(16, STATION_1, no_answer),
            cursor_moved(17, Some(STATION_2)),
            outcome_set(18, STATION_2, worked),
            cursor_moved(19, Some(STATION_3)),
            cursor_moved(20, Some(STATION_2)),
            cursor_moved(21, Some(STATION_4)),
            event(22, Some(NCS), SessionEventBody::SessionClosed),
        ],
    }
}

fn arranged(seq: u64, order: &[Uuid], by_ncs: bool) -> SessionEvent {
    event(
        seq,
        Some(NCS),
        SessionEventBody::RosterArranged {
            order: order.to_vec(),
            arranged: by_ncs,
        },
    )
}

fn arrangement_log() -> Log {
    Log {
        case: "net control arranges the roster, a stray removal and a newcomer keep the \
               arrangement, a reorder keeps it, an arrangement omits an entry and names an \
               unknown id, the view partitions an arrangement under worked-sink, and \
               precedence clears it",
        connections: seed(),
        events: vec![
            started(1),
            bare_add(2, STATION_1, "W1AAA"),
            bare_add(3, STATION_2, "W2BBB"),
            bare_add(4, STATION_3, "W3CCC"),
            arranged(5, &[STATION_3, STATION_1, STATION_2], true),
            event(
                6,
                Some(NCS),
                SessionEventBody::CheckinRemoved {
                    check_in_id: OFF_ROSTER,
                },
            ),
            bare_add(7, STATION_4, "N4DDD"),
            event(
                8,
                Some(NCS),
                SessionEventBody::RosterReordered {
                    order: vec![STATION_2, STATION_3, STATION_1, STATION_4],
                },
            ),
            arranged(9, &[STATION_4, OFF_ROSTER, STATION_1], true),
            event(
                10,
                Some(NCS),
                SessionEventBody::RosterOrderModeSet {
                    mode: RosterOrderMode::WorkedSink,
                },
            ),
            outcome_set(11, STATION_1, Some(StationOutcome::Worked)),
            arranged(12, &[STATION_1, STATION_2, STATION_3, STATION_4], true),
            arranged(13, &[STATION_1, STATION_2, STATION_3, STATION_4], false),
        ],
    }
}

fn enriched(
    seq: u64,
    check_in_id: Uuid,
    name: Option<&str>,
    location: Option<&str>,
    grid: Option<&str>,
) -> SessionEvent {
    event(
        seq,
        None,
        SessionEventBody::CheckinEnriched {
            check_in_id,
            name: name.and_then(|n| parse_name(n).expect("valid name")),
            location: location.and_then(|l| parse_location(l).expect("valid location")),
            grid: grid.map(|g| parse_grid(g).expect("valid grid")),
            source: EnrichmentSource::Qrz,
        },
    )
}

fn add_with_identity(
    seq: u64,
    check_in_id: Uuid,
    callsign: &str,
    name: Option<&str>,
    location: Option<&str>,
    grid: Option<&str>,
) -> SessionEvent {
    event(
        seq,
        Some(NCS),
        SessionEventBody::CheckinAdded {
            check_in_id,
            callsign: call(callsign),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: name.and_then(|n| parse_name(n).expect("valid name")),
            location: location.and_then(|l| parse_location(l).expect("valid location")),
            grid: grid.map(|g| parse_grid(g).expect("valid grid")),
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
        },
    )
}

fn enrichment_log() -> Log {
    Log {
        case: "a late callbook answer carrying nothing bumps the version alone, one keeps the \
               name an edit holds and fills the empty location and grid, one over a full entry \
               changes nothing but the version, one for an absent id is ignored, and one after \
               the close still applies",
        connections: seed(),
        events: vec![
            started(1),
            bare_add(2, STATION_1, "W1AAA"),
            enriched(3, STATION_1, None, None, None),
            add_with_identity(4, STATION_2, "W2BBB", Some("Bob"), None, None),
            enriched(5, STATION_2, Some("Robert"), Some("Boston"), Some("FN42")),
            add_with_identity(
                6,
                STATION_3,
                "W3CCC",
                Some("Ada"),
                Some("Cambridge"),
                Some("FN42ai"),
            ),
            enriched(
                7,
                STATION_3,
                Some("Adelaide"),
                Some("Somerville"),
                Some("FN42aj"),
            ),
            enriched(8, OFF_ROSTER, Some("Nobody"), Some("Nowhere"), None),
            event(9, Some(NCS), SessionEventBody::SessionClosed),
            enriched(10, STATION_1, None, Some("Lowell"), None),
        ],
    }
}

fn enrichment_after_an_edit_log() -> Log {
    Log {
        case: "an edit names a bare entry, then a late answer offering a name, a location and a \
               grid keeps the edited name and its correction and fills the other two",
        connections: seed(),
        events: vec![
            started(1),
            bare_add(2, STATION_4, "W4DDD"),
            event(
                3,
                Some(NCS),
                SessionEventBody::CheckinUpdated {
                    check_in_id: STATION_4,
                    callsign: call("W4DDD"),
                    name: parse_name("Dora").expect("valid name"),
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
                },
            ),
            enriched(4, STATION_4, Some("Dorothy"), Some("Durham"), Some("FM05")),
        ],
    }
}

fn logs() -> Vec<Log> {
    vec![
        cursor_log(),
        corrections_log(),
        control_log(),
        ordering_log(),
        roll_call_log(),
        rounds_log(),
        worked_sink_view_log(),
        arrangement_log(),
        enrichment_log(),
        enrichment_after_an_edit_log(),
    ]
}

fn lifecycle_token(lifecycle: SessionLifecycle) -> &'static str {
    match lifecycle {
        SessionLifecycle::Scheduled => "scheduled",
        SessionLifecycle::Live => "live",
        SessionLifecycle::Closed => "closed",
    }
}

// THE Rust half of the shared projection. Destructured with no `..`, so a new
// fold field does not compile here until someone decides whether the browser
// mirrors it; vitest builds the same keys from the reducer's state.
fn projection(state: &SessionState, seed: &[NetConnectionWire]) -> Value {
    let SessionState {
        lifecycle,
        started_at,
        closed_at,
        // The browser holds the overlaid list instead, projected as `connections`.
        connection_frequencies: _,
        // A historical-read aid that reaches no wire.
        frequency_moves: _,
        definition_id,
        definition_version,
        roster,
        arranged,
        order_seq,
        working_check_in_id,
        net_note,
        roster_order_mode,
        active_ncs_account_id,
        active_ncs_callsign,
        control_state,
        stalled_at,
        // The server enforces the block; the browser keeps no blocklist.
        blocked_account_ids: _,
        // Projected as `round`, through the one statement of count + 1.
        rounds_started: _,
        roll_seq,
        last_seq,
    } = state;
    json!({
        "lifecycle": lifecycle_token(*lifecycle),
        "startedAt": started_at.map(rfc3339),
        "closedAt": closed_at.map(rfc3339),
        "connections": state.live_connections(seed),
        "definitionId": definition_id,
        "definitionVersion": definition_version,
        "roster": roster.iter().map(entry_projection).collect::<Vec<_>>(),
        "viewOrder": view_ids(state),
        "workingCheckInId": working_check_in_id,
        "netNote": net_note.as_ref().map(|n| n.as_str()),
        "rosterOrderMode": roster_order_mode.as_str(),
        "activeNcsAccountId": active_ncs_account_id,
        "activeNcsCallsign": active_ncs_callsign.as_ref().map(Callsign::as_str),
        "controlState": control_state.as_str(),
        "stalledAt": stalled_at.map(rfc3339),
        "round": state.current_round(),
        "rollSeq": roll_seq,
        "orderSeq": order_seq,
        "arranged": arranged,
        "lastSeq": last_seq,
    })
}

fn view_ids(state: &SessionState) -> Vec<Uuid> {
    roster_view(state).iter().map(|e| e.check_in_id).collect()
}

fn base_ids(state: &SessionState) -> Vec<Uuid> {
    state.roster.iter().map(|e| e.check_in_id).collect()
}

fn entry_projection(entry: &RosterEntry) -> Value {
    let RosterEntry {
        check_in_id,
        callsign,
        added_at,
        added_by,
        // A log cursor that reaches no wire.
        added_seq: _,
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
        outcome_history,
        version,
        via,
        relayed_by,
        added_by_callsign,
        corrections,
    } = entry;
    let (outcome_token, attempts) = outcome_wire(*outcome);
    json!({
        "checkInId": check_in_id,
        "callsign": callsign.as_str(),
        "addedAt": rfc3339(*added_at),
        "addedBy": added_by,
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
        "via": via.as_ref().map(via_of),
        "relayedBy": relayed_by.as_ref().map(Callsign::as_str),
        "addedByCallsign": added_by_callsign.as_ref().map(Callsign::as_str),
        "worked": entry.worked(),
        "outcome": outcome_token,
        "attempts": attempts,
        "outcomeHistory": outcome_history_wire(outcome_history),
        "version": version,
        "corrections": corrections.iter().map(correction_projection).collect::<Vec<_>>(),
    })
}

// A `via` side is compared structured, never as a label: Rust resolves the label
// at projection against the live set, the browser freezes it at fold time, and
// that disagreement after a mid-session QSY is already recorded as known.
fn correction_projection(correction: &Correction) -> Value {
    let Correction {
        field,
        from,
        to,
        at,
    } = correction;
    json!({
        "field": field.as_str(),
        "from": from.as_ref().map(correction_side),
        "to": to.as_ref().map(correction_side),
        "at": rfc3339(*at),
    })
}

fn correction_side(value: &CorrectionValue) -> Value {
    match value {
        CorrectionValue::Text(text) => json!(text),
        CorrectionValue::Via(via) => json!(via_of(via)),
    }
}

fn without_last_seq(mut projected: Value) -> Value {
    if let Some(object) = projected.as_object_mut() {
        object.remove("lastSeq");
    }
    projected
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Shape {
    AddWithEveryOptional,
    AddViaUnlisted,
    AddWithNoOptionals,
    ReAddOfPresentId,
    ViaCleared,
    NoteReplacedWithoutCorrection,
    UpdateOfAbsentId,
    RemovalOfCursorEntry,
    RemovalOfAnotherEntry,
    WorkedSetToAnotherStation,
    WorkedSetToNull,
    WorkedSetRepeatsCursor,
    WorkedSetToOffRosterId,
    WorkedSetAfterClose,
    ReorderOmittingAnEntry,
    ReorderNamingUnknownId,
    FrequencyChangedOnSeededConnection,
    FrequencyChangedOutsideSeed,
    StalledThenResumed,
    StalledThenHandedOff,
    ClosedWhileStalled,
    NetNoteSet,
    NetNoteCleared,
    OrderModeSetToWorkedSink,
    OrderModeSetToManual,
    NonAdvancingSeq,
    OutcomeSetToWorked,
    OutcomeSetToNoAnswer,
    OutcomeSetToNoneUnworkingAStation,
    OutcomeSetChangesNoAnswerAttempts,
    OutcomeSetToOffRosterId,
    CursorMovedLeavingAnUncalledStation,
    CursorMovedToNull,
    CursorMovedToOffRosterId,
    WorkedSetAwayFromNoAnswer,
    RollCallKindAfterClose,
    OutcomeSetToNoneOverANoAnswer,
    CursorMovedFromNone,
    RoundStartedOverEveryOutcomeWithCursor,
    RoundStartedGrowingAHistory,
    RoundStartedSkippingAnUncalledEntryWithHistory,
    RoundStartedRepeatingTheCurrentRound,
    RoundStartedSkippingARound,
    RoundStartedAfterClose,
    AddAfterARoundStarted,
    WorkedSetInALaterRound,
    ViewSinksWithoutARecordedReorder,
    NoAnswerAfterAWorkedRoundStaysWaiting,
    CursorOnAWorkedStationKeptWaiting,
    RoundStartedRestoresTheBaseOrder,
    CloseUnderWorkedSinkShowsTheBase,
    ArrangementChangesTheOrder,
    PrecedenceClearsAnArrangement,
    ArrangementOmittingAnEntry,
    ArrangementNamingUnknownId,
    ReorderWhileArranged,
    AddToAnArrangedRoster,
    RemovalOfAbsentId,
    ArrangementPartitionedByTheView,
    EnrichmentFillsTheEmptyFieldsAndKeepsTheFilledOne,
    EnrichmentOverAFullEntryBumpsOnly,
    EnrichmentOfAbsentId,
    EnrichmentAfterClose,
    EnrichmentCarryingNothing,
    EnrichmentAfterACorrection,
}

// Bumped by hand with a new shape's arm in `shape_ordinal`; the array below then
// cannot compile until it lists the new shape.
const SHAPE_COUNT: usize = 65;

// Exhaustive and wildcard-free, for the same reason as `ordinal`: a shape the
// enum has but SHAPES omits would compile and never be required of the corpus.
fn shape_ordinal(shape: Shape) -> usize {
    match shape {
        Shape::AddWithEveryOptional => below::<0, SHAPE_COUNT>(),
        Shape::AddViaUnlisted => below::<1, SHAPE_COUNT>(),
        Shape::AddWithNoOptionals => below::<2, SHAPE_COUNT>(),
        Shape::ReAddOfPresentId => below::<3, SHAPE_COUNT>(),
        Shape::ViaCleared => below::<4, SHAPE_COUNT>(),
        Shape::NoteReplacedWithoutCorrection => below::<5, SHAPE_COUNT>(),
        Shape::UpdateOfAbsentId => below::<6, SHAPE_COUNT>(),
        Shape::RemovalOfCursorEntry => below::<7, SHAPE_COUNT>(),
        Shape::RemovalOfAnotherEntry => below::<8, SHAPE_COUNT>(),
        Shape::WorkedSetToAnotherStation => below::<9, SHAPE_COUNT>(),
        Shape::WorkedSetToNull => below::<10, SHAPE_COUNT>(),
        Shape::WorkedSetRepeatsCursor => below::<11, SHAPE_COUNT>(),
        Shape::WorkedSetToOffRosterId => below::<12, SHAPE_COUNT>(),
        Shape::WorkedSetAfterClose => below::<13, SHAPE_COUNT>(),
        Shape::ReorderOmittingAnEntry => below::<14, SHAPE_COUNT>(),
        Shape::ReorderNamingUnknownId => below::<15, SHAPE_COUNT>(),
        Shape::FrequencyChangedOnSeededConnection => below::<16, SHAPE_COUNT>(),
        Shape::FrequencyChangedOutsideSeed => below::<17, SHAPE_COUNT>(),
        Shape::StalledThenResumed => below::<18, SHAPE_COUNT>(),
        Shape::StalledThenHandedOff => below::<19, SHAPE_COUNT>(),
        Shape::ClosedWhileStalled => below::<20, SHAPE_COUNT>(),
        Shape::NetNoteSet => below::<21, SHAPE_COUNT>(),
        Shape::NetNoteCleared => below::<22, SHAPE_COUNT>(),
        Shape::OrderModeSetToWorkedSink => below::<23, SHAPE_COUNT>(),
        Shape::OrderModeSetToManual => below::<24, SHAPE_COUNT>(),
        Shape::NonAdvancingSeq => below::<25, SHAPE_COUNT>(),
        Shape::OutcomeSetToWorked => below::<26, SHAPE_COUNT>(),
        Shape::OutcomeSetToNoAnswer => below::<27, SHAPE_COUNT>(),
        Shape::OutcomeSetToNoneUnworkingAStation => below::<28, SHAPE_COUNT>(),
        Shape::OutcomeSetChangesNoAnswerAttempts => below::<29, SHAPE_COUNT>(),
        Shape::OutcomeSetToOffRosterId => below::<30, SHAPE_COUNT>(),
        Shape::CursorMovedLeavingAnUncalledStation => below::<31, SHAPE_COUNT>(),
        Shape::CursorMovedToNull => below::<32, SHAPE_COUNT>(),
        Shape::CursorMovedToOffRosterId => below::<33, SHAPE_COUNT>(),
        Shape::WorkedSetAwayFromNoAnswer => below::<34, SHAPE_COUNT>(),
        Shape::RollCallKindAfterClose => below::<35, SHAPE_COUNT>(),
        Shape::OutcomeSetToNoneOverANoAnswer => below::<36, SHAPE_COUNT>(),
        Shape::CursorMovedFromNone => below::<37, SHAPE_COUNT>(),
        Shape::RoundStartedOverEveryOutcomeWithCursor => below::<38, SHAPE_COUNT>(),
        Shape::RoundStartedGrowingAHistory => below::<39, SHAPE_COUNT>(),
        Shape::RoundStartedSkippingAnUncalledEntryWithHistory => below::<40, SHAPE_COUNT>(),
        Shape::RoundStartedRepeatingTheCurrentRound => below::<41, SHAPE_COUNT>(),
        Shape::RoundStartedSkippingARound => below::<42, SHAPE_COUNT>(),
        Shape::RoundStartedAfterClose => below::<43, SHAPE_COUNT>(),
        Shape::AddAfterARoundStarted => below::<44, SHAPE_COUNT>(),
        Shape::WorkedSetInALaterRound => below::<45, SHAPE_COUNT>(),
        Shape::ViewSinksWithoutARecordedReorder => below::<46, SHAPE_COUNT>(),
        Shape::NoAnswerAfterAWorkedRoundStaysWaiting => below::<47, SHAPE_COUNT>(),
        Shape::CursorOnAWorkedStationKeptWaiting => below::<48, SHAPE_COUNT>(),
        Shape::RoundStartedRestoresTheBaseOrder => below::<49, SHAPE_COUNT>(),
        Shape::CloseUnderWorkedSinkShowsTheBase => below::<50, SHAPE_COUNT>(),
        Shape::ArrangementChangesTheOrder => below::<51, SHAPE_COUNT>(),
        Shape::PrecedenceClearsAnArrangement => below::<52, SHAPE_COUNT>(),
        Shape::ArrangementOmittingAnEntry => below::<53, SHAPE_COUNT>(),
        Shape::ArrangementNamingUnknownId => below::<54, SHAPE_COUNT>(),
        Shape::ReorderWhileArranged => below::<55, SHAPE_COUNT>(),
        Shape::AddToAnArrangedRoster => below::<56, SHAPE_COUNT>(),
        Shape::RemovalOfAbsentId => below::<57, SHAPE_COUNT>(),
        Shape::ArrangementPartitionedByTheView => below::<58, SHAPE_COUNT>(),
        Shape::EnrichmentFillsTheEmptyFieldsAndKeepsTheFilledOne => below::<59, SHAPE_COUNT>(),
        Shape::EnrichmentOverAFullEntryBumpsOnly => below::<60, SHAPE_COUNT>(),
        Shape::EnrichmentOfAbsentId => below::<61, SHAPE_COUNT>(),
        Shape::EnrichmentAfterClose => below::<62, SHAPE_COUNT>(),
        Shape::EnrichmentCarryingNothing => below::<63, SHAPE_COUNT>(),
        Shape::EnrichmentAfterACorrection => below::<64, SHAPE_COUNT>(),
    }
}

const SHAPES: [Shape; SHAPE_COUNT] = [
    Shape::AddWithEveryOptional,
    Shape::AddViaUnlisted,
    Shape::AddWithNoOptionals,
    Shape::ReAddOfPresentId,
    Shape::ViaCleared,
    Shape::NoteReplacedWithoutCorrection,
    Shape::UpdateOfAbsentId,
    Shape::RemovalOfCursorEntry,
    Shape::RemovalOfAnotherEntry,
    Shape::WorkedSetToAnotherStation,
    Shape::WorkedSetToNull,
    Shape::WorkedSetRepeatsCursor,
    Shape::WorkedSetToOffRosterId,
    Shape::WorkedSetAfterClose,
    Shape::ReorderOmittingAnEntry,
    Shape::ReorderNamingUnknownId,
    Shape::FrequencyChangedOnSeededConnection,
    Shape::FrequencyChangedOutsideSeed,
    Shape::StalledThenResumed,
    Shape::StalledThenHandedOff,
    Shape::ClosedWhileStalled,
    Shape::NetNoteSet,
    Shape::NetNoteCleared,
    Shape::OrderModeSetToWorkedSink,
    Shape::OrderModeSetToManual,
    Shape::NonAdvancingSeq,
    Shape::OutcomeSetToWorked,
    Shape::OutcomeSetToNoAnswer,
    Shape::OutcomeSetToNoneUnworkingAStation,
    Shape::OutcomeSetChangesNoAnswerAttempts,
    Shape::OutcomeSetToOffRosterId,
    Shape::CursorMovedLeavingAnUncalledStation,
    Shape::CursorMovedToNull,
    Shape::CursorMovedToOffRosterId,
    Shape::WorkedSetAwayFromNoAnswer,
    Shape::RollCallKindAfterClose,
    Shape::OutcomeSetToNoneOverANoAnswer,
    Shape::CursorMovedFromNone,
    Shape::RoundStartedOverEveryOutcomeWithCursor,
    Shape::RoundStartedGrowingAHistory,
    Shape::RoundStartedSkippingAnUncalledEntryWithHistory,
    Shape::RoundStartedRepeatingTheCurrentRound,
    Shape::RoundStartedSkippingARound,
    Shape::RoundStartedAfterClose,
    Shape::AddAfterARoundStarted,
    Shape::WorkedSetInALaterRound,
    Shape::ViewSinksWithoutARecordedReorder,
    Shape::NoAnswerAfterAWorkedRoundStaysWaiting,
    Shape::CursorOnAWorkedStationKeptWaiting,
    Shape::RoundStartedRestoresTheBaseOrder,
    Shape::CloseUnderWorkedSinkShowsTheBase,
    Shape::ArrangementChangesTheOrder,
    Shape::PrecedenceClearsAnArrangement,
    Shape::ArrangementOmittingAnEntry,
    Shape::ArrangementNamingUnknownId,
    Shape::ReorderWhileArranged,
    Shape::AddToAnArrangedRoster,
    Shape::RemovalOfAbsentId,
    Shape::ArrangementPartitionedByTheView,
    Shape::EnrichmentFillsTheEmptyFieldsAndKeepsTheFilledOne,
    Shape::EnrichmentOverAFullEntryBumpsOnly,
    Shape::EnrichmentOfAbsentId,
    Shape::EnrichmentAfterClose,
    Shape::EnrichmentCarryingNothing,
    Shape::EnrichmentAfterACorrection,
];

fn add_shape(prior: &SessionState, body: &SessionEventBody) -> Option<Shape> {
    let SessionEventBody::CheckinAdded {
        check_in_id,
        callsign: _,
        client_event_id,
        signal_report,
        staying: _,
        name,
        location,
        grid,
        source,
        via,
        relayed_by,
        added_by_callsign,
    } = body
    else {
        return None;
    };
    if prior.roster.iter().any(|e| e.check_in_id == *check_in_id) {
        return Some(Shape::ReAddOfPresentId);
    }
    let every_optional = client_event_id.is_some()
        && signal_report.is_some()
        && name.is_some()
        && location.is_some()
        && grid.is_some()
        && relayed_by.is_some()
        && added_by_callsign.is_some()
        && *source == CheckInSource::SelfService
        && matches!(via, Some(Via::Connection(_)));
    let no_optionals = client_event_id.is_none()
        && signal_report.is_none()
        && name.is_none()
        && location.is_none()
        && grid.is_none()
        && relayed_by.is_none()
        && added_by_callsign.is_none()
        && via.is_none();
    if every_optional {
        Some(Shape::AddWithEveryOptional)
    } else if matches!(via, Some(Via::Unlisted(_))) {
        Some(Shape::AddViaUnlisted)
    } else if no_optionals {
        Some(Shape::AddWithNoOptionals)
    } else {
        None
    }
}

fn update_shapes(
    prior: &SessionState,
    after: &SessionState,
    body: &SessionEventBody,
) -> Vec<Shape> {
    let SessionEventBody::CheckinUpdated {
        check_in_id,
        notes,
        public_note,
        via,
        ..
    } = body
    else {
        return Vec::new();
    };
    let find = |state: &SessionState| {
        state
            .roster
            .iter()
            .find(|e| e.check_in_id == *check_in_id)
            .cloned()
    };
    let (Some(before), Some(edited)) = (find(prior), find(after)) else {
        return vec![Shape::UpdateOfAbsentId];
    };
    let mut found = Vec::new();
    if before.via.is_some() && via.is_none() {
        found.push(Shape::ViaCleared);
    }
    let note_moved = before.notes != *notes || before.public_note != *public_note;
    if note_moved && edited.corrections.len() == before.corrections.len() {
        found.push(Shape::NoteReplacedWithoutCorrection);
    }
    found
}

fn worked_set_shape(prior: &SessionState, target: Option<Uuid>) -> Option<Shape> {
    if prior.lifecycle == SessionLifecycle::Closed {
        return Some(Shape::WorkedSetAfterClose);
    }
    let entry = |id: Uuid| prior.roster.iter().find(|e| e.check_in_id == id);
    let cursor = prior.working_check_in_id;
    // A move or clear off a station already worked changes nothing projected, so
    // only one that completes an unworked station counts.
    let cursor_unworked = cursor.and_then(entry).is_some_and(|e| !e.worked());
    match target {
        Some(id) if entry(id).is_none() => Some(Shape::WorkedSetToOffRosterId),
        Some(id) if cursor == Some(id) => Some(Shape::WorkedSetRepeatsCursor),
        Some(_) if cursor_unworked => Some(Shape::WorkedSetToAnotherStation),
        None if cursor_unworked => Some(Shape::WorkedSetToNull),
        _ => None,
    }
}

// Each shape needs the prior state that makes the event matter: an outcome it
// actually replaces, or a cursor that is set when it moves.
fn outcome_set_shape(
    prior: &SessionState,
    after: &SessionState,
    check_in_id: Uuid,
    outcome: Option<StationOutcome>,
) -> Option<Shape> {
    let find = |state: &SessionState| {
        state
            .roster
            .iter()
            .find(|e| e.check_in_id == check_in_id)
            .cloned()
    };
    let (Some(before), Some(set)) = (find(prior), find(after)) else {
        return Some(Shape::OutcomeSetToOffRosterId);
    };
    match (before.outcome, outcome) {
        (
            Some(StationOutcome::NoAnswer { attempts: was }),
            Some(StationOutcome::NoAnswer { attempts }),
        ) if was != attempts => Some(Shape::OutcomeSetChangesNoAnswerAttempts),
        (Some(StationOutcome::NoAnswer { .. }), Some(StationOutcome::NoAnswer { .. })) => None,
        (Some(StationOutcome::NoAnswer { .. }), None) => Some(Shape::OutcomeSetToNoneOverANoAnswer),
        (_, Some(StationOutcome::NoAnswer { .. })) => Some(Shape::OutcomeSetToNoAnswer),
        (Some(StationOutcome::Worked), None) if before.worked() && !set.worked() => {
            Some(Shape::OutcomeSetToNoneUnworkingAStation)
        }
        (was, Some(StationOutcome::Worked)) if was != Some(StationOutcome::Worked) => {
            Some(Shape::OutcomeSetToWorked)
        }
        _ => None,
    }
}

fn cursor_moved_shape(prior: &SessionState, target: Option<Uuid>) -> Option<Shape> {
    let entry = |id: Uuid| prior.roster.iter().find(|e| e.check_in_id == id);
    if prior.working_check_in_id.is_none() {
        return target
            .filter(|id| entry(*id).is_some())
            .map(|_| Shape::CursorMovedFromNone);
    }
    let left = prior.working_check_in_id.and_then(entry)?;
    match target {
        None => Some(Shape::CursorMovedToNull),
        Some(id) if entry(id).is_none() => Some(Shape::CursorMovedToOffRosterId),
        Some(id) if id != left.check_in_id && left.outcome.is_none() => {
            Some(Shape::CursorMovedLeavingAnUncalledStation)
        }
        Some(_) => None,
    }
}

// An ignored start counts only over state an applied one would have moved, and
// an applied one only over the entries that make each part of the arm run.
fn round_started_shapes(prior: &SessionState, round: u32) -> Vec<Shape> {
    let current = prior.current_round();
    if current.checked_add(1) != Some(round) {
        let something_to_move =
            prior.working_check_in_id.is_some() || prior.roster.iter().any(|e| e.outcome.is_some());
        return match round {
            _ if !something_to_move => Vec::new(),
            r if r == current => vec![Shape::RoundStartedRepeatingTheCurrentRound],
            r if r > current => vec![Shape::RoundStartedSkippingARound],
            _ => Vec::new(),
        };
    }
    if prior.lifecycle == SessionLifecycle::Closed {
        return vec![Shape::RoundStartedAfterClose];
    }
    let has = |pred: &dyn Fn(&RosterEntry) -> bool| prior.roster.iter().any(pred);
    let mut found = Vec::new();
    if prior.working_check_in_id.is_some()
        && has(&|e| e.outcome == Some(StationOutcome::Worked))
        && has(&|e| matches!(e.outcome, Some(StationOutcome::NoAnswer { .. })))
        && has(&|e| e.outcome.is_none())
    {
        found.push(Shape::RoundStartedOverEveryOutcomeWithCursor);
    }
    if has(&|e| !e.outcome_history.is_empty() && e.outcome.is_some()) {
        found.push(Shape::RoundStartedGrowingAHistory);
    }
    if has(&|e| !e.outcome_history.is_empty() && e.outcome.is_none()) {
        found.push(Shape::RoundStartedSkippingAnUncalledEntryWithHistory);
    }
    found
}

// The partition with no cursor exemption, so a shape can require a state where
// the exemption actually changes the order.
fn sunk_ignoring_the_cursor(state: &SessionState) -> Vec<Uuid> {
    let worked = |e: &&RosterEntry| e.outcome == Some(StationOutcome::Worked);
    let (sunk, waiting): (Vec<&RosterEntry>, Vec<&RosterEntry>) =
        state.roster.iter().partition(worked);
    waiting
        .into_iter()
        .chain(sunk)
        .map(|e| e.check_in_id)
        .collect()
}

// Four of these shapes need a state where the view and the base order disagree,
// so a view that returned the base order would reach none of them. The no-answer
// shape instead needs a station worked in an earlier round whose outcome this
// round is a no-answer: the any-round predicate would sink it, so the pinned
// `viewOrder` at that step is what catches the wrong predicate.
fn view_shapes(prior: &SessionState, after: &SessionState, body: &SessionEventBody) -> Vec<Shape> {
    let live_worked_sink = after.lifecycle == SessionLifecycle::Live
        && after.roster_order_mode == RosterOrderMode::WorkedSink;
    let sunk_before = view_ids(prior) != base_ids(prior);
    let sunk_after = view_ids(after) != base_ids(after);
    let mut found = Vec::new();
    if sunk_after
        && view_ids(prior) != view_ids(after)
        && !matches!(
            body,
            SessionEventBody::RosterReordered { .. } | SessionEventBody::RosterArranged { .. }
        )
    {
        found.push(Shape::ViewSinksWithoutARecordedReorder);
    }
    if let SessionEventBody::StationOutcomeSet {
        check_in_id,
        outcome: Some(StationOutcome::NoAnswer { .. }),
    } = body
        && live_worked_sink
        && after
            .roster
            .iter()
            .any(|e| e.check_in_id == *check_in_id && e.worked())
    {
        found.push(Shape::NoAnswerAfterAWorkedRoundStaysWaiting);
    }
    let cursor_worked = after.roster.iter().any(|e| {
        Some(e.check_in_id) == after.working_check_in_id
            && e.outcome == Some(StationOutcome::Worked)
    });
    if live_worked_sink && cursor_worked && view_ids(after) != sunk_ignoring_the_cursor(after) {
        found.push(Shape::CursorOnAWorkedStationKeptWaiting);
    }
    match body {
        SessionEventBody::RoundStarted { .. } if sunk_before && !sunk_after => {
            found.push(Shape::RoundStartedRestoresTheBaseOrder);
        }
        SessionEventBody::SessionClosed if sunk_before && !sunk_after => {
            found.push(Shape::CloseUnderWorkedSinkShowsTheBase);
        }
        _ => {}
    }
    found
}

// Each needs the prior state that makes the arrangement matter: an order it
// actually changes, a flag it actually clears, or a worked station the view
// must partition out of the arranged order.
fn arrangement_shapes(
    prior: &SessionState,
    after: &SessionState,
    body: &SessionEventBody,
) -> Vec<Shape> {
    let mut found = Vec::new();
    match body {
        SessionEventBody::RosterArranged { order, arranged } => {
            let on_roster = |id: &Uuid| prior.roster.iter().any(|e| e.check_in_id == *id);
            if *arranged && base_ids(prior) != base_ids(after) {
                found.push(Shape::ArrangementChangesTheOrder);
            }
            if !*arranged && prior.arranged {
                found.push(Shape::PrecedenceClearsAnArrangement);
            }
            if prior.roster.iter().any(|e| !order.contains(&e.check_in_id)) {
                found.push(Shape::ArrangementOmittingAnEntry);
            }
            if order.iter().any(|id| !on_roster(id)) {
                found.push(Shape::ArrangementNamingUnknownId);
            }
            let live_worked_sink = after.lifecycle == SessionLifecycle::Live
                && after.roster_order_mode == RosterOrderMode::WorkedSink;
            if live_worked_sink && view_ids(after) != base_ids(after) {
                found.push(Shape::ArrangementPartitionedByTheView);
            }
        }
        SessionEventBody::RosterReordered { .. } if prior.arranged => {
            found.push(Shape::ReorderWhileArranged);
        }
        SessionEventBody::CheckinAdded { check_in_id, .. }
            if prior.arranged && !prior.roster.iter().any(|e| e.check_in_id == *check_in_id) =>
        {
            found.push(Shape::AddToAnArrangedRoster);
        }
        SessionEventBody::CheckinRemoved { check_in_id }
            if !prior.roster.iter().any(|e| e.check_in_id == *check_in_id) =>
        {
            found.push(Shape::RemovalOfAbsentId);
        }
        _ => {}
    }
    found
}

// Each needs the prior state that makes the rule visible: a field the entry
// holds beside one it lacks, an entry holding all three, a closed session, an
// absent id, a payload with nothing to fill, and an entry an edit corrected,
// whose correction a fill must leave as it found it.
fn enrichment_shapes(prior: &SessionState, body: &SessionEventBody) -> Vec<Shape> {
    let SessionEventBody::CheckinEnriched {
        check_in_id,
        name,
        location,
        grid,
        source: _,
    } = body
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if name.is_none() && location.is_none() && grid.is_none() {
        found.push(Shape::EnrichmentCarryingNothing);
    }
    let Some(before) = prior.roster.iter().find(|e| e.check_in_id == *check_in_id) else {
        found.push(Shape::EnrichmentOfAbsentId);
        return found;
    };
    if prior.lifecycle == SessionLifecycle::Closed {
        found.push(Shape::EnrichmentAfterClose);
    }
    let offered_and_held = [
        (name.is_some(), before.name.is_some()),
        (location.is_some(), before.location.is_some()),
        (grid.is_some(), before.grid.is_some()),
    ];
    let keeps_one = offered_and_held
        .iter()
        .any(|(offered, held)| *offered && *held);
    let fills_one = offered_and_held
        .iter()
        .any(|(offered, held)| *offered && !*held);
    if keeps_one && fills_one {
        found.push(Shape::EnrichmentFillsTheEmptyFieldsAndKeepsTheFilledOne);
    }
    if fills_one && !before.corrections.is_empty() {
        found.push(Shape::EnrichmentAfterACorrection);
    }
    if offered_and_held
        .iter()
        .all(|(offered, held)| *offered && *held)
    {
        found.push(Shape::EnrichmentOverAFullEntryBumpsOnly);
    }
    found
}

fn shapes_of(
    seed: &[NetConnectionWire],
    prior: &SessionState,
    after: &SessionState,
    event: &SessionEvent,
) -> Vec<Shape> {
    if event.seq <= prior.last_seq {
        return vec![Shape::NonAdvancingSeq];
    }
    let on_roster = |id: &Uuid| prior.roster.iter().any(|e| e.check_in_id == *id);
    let stalled = prior.control_state == ControlState::Stalled;
    let body = &event.body;
    let mut found: Vec<Shape> = add_shape(prior, body).into_iter().collect();
    found.extend(update_shapes(prior, after, body));
    found.extend(view_shapes(prior, after, body));
    found.extend(arrangement_shapes(prior, after, body));
    found.extend(enrichment_shapes(prior, body));
    match body {
        SessionEventBody::CheckinRemoved { check_in_id }
            if prior.working_check_in_id == Some(*check_in_id) =>
        {
            found.push(Shape::RemovalOfCursorEntry);
        }
        SessionEventBody::CheckinRemoved { check_in_id }
            if prior.working_check_in_id.is_some() && on_roster(check_in_id) =>
        {
            found.push(Shape::RemovalOfAnotherEntry);
        }
        SessionEventBody::StationWorkedSet { check_in_id } => {
            found.extend(worked_set_shape(prior, *check_in_id));
            let left_a_no_answer = prior
                .working_check_in_id
                .filter(|cursor| *check_in_id != Some(*cursor))
                .and_then(|cursor| prior.roster.iter().find(|e| e.check_in_id == cursor))
                .is_some_and(|e| matches!(e.outcome, Some(StationOutcome::NoAnswer { .. })));
            let lands = check_in_id.is_none_or(|id| on_roster(&id));
            if left_a_no_answer && lands {
                found.push(Shape::WorkedSetAwayFromNoAnswer);
            }
            // Marking a station worked in a later round writes this round's
            // outcome and must leave the history it already has alone.
            let marks_one_with_history = prior
                .working_check_in_id
                .filter(|cursor| *check_in_id != Some(*cursor))
                .and_then(|cursor| prior.roster.iter().find(|e| e.check_in_id == cursor))
                .is_some_and(|e| {
                    !e.outcome_history.is_empty() && e.outcome != Some(StationOutcome::Worked)
                });
            if prior.rounds_started > 0 && marks_one_with_history && lands {
                found.push(Shape::WorkedSetInALaterRound);
            }
        }
        SessionEventBody::CheckinAdded { check_in_id, .. }
            if !on_roster(check_in_id)
                && prior.roster.iter().any(|e| !e.outcome_history.is_empty()) =>
        {
            found.push(Shape::AddAfterARoundStarted);
        }
        SessionEventBody::RoundStarted { round } => {
            found.extend(round_started_shapes(prior, *round));
        }
        SessionEventBody::StationOutcomeSet { .. } | SessionEventBody::CursorMoved { .. }
            if prior.lifecycle == SessionLifecycle::Closed =>
        {
            found.push(Shape::RollCallKindAfterClose);
        }
        SessionEventBody::StationOutcomeSet {
            check_in_id,
            outcome,
        } => {
            found.extend(outcome_set_shape(prior, after, *check_in_id, *outcome));
        }
        SessionEventBody::CursorMoved { check_in_id } => {
            found.extend(cursor_moved_shape(prior, *check_in_id));
        }
        SessionEventBody::RosterReordered { order } => {
            if order.iter().any(|id| !on_roster(id)) {
                found.push(Shape::ReorderNamingUnknownId);
            }
            if prior.roster.iter().any(|e| !order.contains(&e.check_in_id)) {
                found.push(Shape::ReorderOmittingAnEntry);
            }
        }
        SessionEventBody::FrequencyChanged { connection_id, .. } => {
            found.push(if seed.iter().any(|c| c.id == *connection_id) {
                Shape::FrequencyChangedOnSeededConnection
            } else {
                Shape::FrequencyChangedOutsideSeed
            });
        }
        SessionEventBody::NcsResumed if stalled => found.push(Shape::StalledThenResumed),
        SessionEventBody::ControlHandedOff { .. } if stalled => {
            found.push(Shape::StalledThenHandedOff);
        }
        SessionEventBody::SessionClosed if stalled => found.push(Shape::ClosedWhileStalled),
        SessionEventBody::SessionNoteSet { note: Some(_) } => found.push(Shape::NetNoteSet),
        SessionEventBody::SessionNoteSet { note: None } if prior.net_note.is_some() => {
            found.push(Shape::NetNoteCleared);
        }
        SessionEventBody::RosterOrderModeSet { mode } if *mode != prior.roster_order_mode => {
            found.push(match mode {
                RosterOrderMode::WorkedSink => Shape::OrderModeSetToWorkedSink,
                RosterOrderMode::Manual => Shape::OrderModeSetToManual,
            });
        }
        _ => {}
    }
    found
}

fn derived_correction_fields(prior: &SessionState, after: &SessionState) -> Vec<usize> {
    after
        .roster
        .iter()
        .flat_map(|edited| {
            let already = prior
                .roster
                .iter()
                .find(|e| e.check_in_id == edited.check_in_id)
                .map_or(edited.corrections.len(), |e| e.corrections.len());
            edited.corrections[already..]
                .iter()
                .map(|c| correction_field_ordinal(c.field))
        })
        .collect()
}

#[derive(Default)]
struct Coverage {
    shapes: BTreeSet<Shape>,
    kinds: BTreeSet<&'static str>,
    effective_kinds: BTreeSet<&'static str>,
    // The fields the single most thorough update derived, not a union over
    // updates: one edit has to derive every field at once.
    fields_of_one_update: BTreeSet<usize>,
}

// Computed from the events and the state the fold had before each one, never
// from a log's `case`.
fn coverage(logs: &[Log]) -> Coverage {
    let mut seen = Coverage::default();
    for log in logs {
        let mut prior = SessionState::default();
        for event in &log.events {
            let after = fold(prior.clone(), event);
            seen.shapes
                .extend(shapes_of(&log.connections, &prior, &after, event));
            if event.seq > prior.last_seq {
                seen.kinds.insert(event.body.kind());
                if without_last_seq(projection(&prior, &log.connections))
                    != without_last_seq(projection(&after, &log.connections))
                {
                    seen.effective_kinds.insert(event.body.kind());
                }
            }
            let derived: BTreeSet<usize> = derived_correction_fields(&prior, &after)
                .into_iter()
                .collect();
            if derived.len() > seen.fields_of_one_update.len() {
                seen.fields_of_one_update = derived;
            }
            prior = after;
        }
    }
    seen
}

#[test]
fn the_corpus_reaches_every_kind_and_every_ruled_shape() {
    let seen = coverage(&logs());
    let kinds: BTreeSet<&str> = kind_list().into_iter().collect();
    assert_eq!(seen.kinds, kinds, "the kinds the corpus folds");
    for kind in DECLARED_NO_OP_KINDS {
        assert!(
            kinds.contains(kind),
            "{kind} is declared a no-op but is no kind"
        );
    }
    let disagreements: Vec<&str> = kinds
        .iter()
        .copied()
        .filter(|kind| DECLARED_NO_OP_KINDS.contains(kind) == seen.effective_kinds.contains(kind))
        .collect();
    assert!(
        disagreements.is_empty(),
        "these kinds disagree with the no-op declaration on the projection: {disagreements:?}"
    );
    let missing: Vec<Shape> = SHAPES
        .into_iter()
        .filter(|shape| !seen.shapes.contains(shape))
        .collect();
    assert!(missing.is_empty(), "no log reaches {missing:?}");
    assert_eq!(
        seen.fields_of_one_update,
        (0..CORRECTION_FIELD_COUNT).collect::<BTreeSet<_>>(),
        "one update derives every correction field"
    );
}

#[test]
fn the_shape_list_is_one_entry_per_shape() {
    assert_eq!(
        SHAPES.map(shape_ordinal),
        std::array::from_fn::<usize, SHAPE_COUNT, _>(|i| i),
        "SHAPES lists every shape exactly once, in ordinal order"
    );
}

fn rendered_corpus() -> String {
    let corpus: Vec<Value> = logs()
        .iter()
        .map(|log| {
            let mut state = SessionState::default();
            let expected: Vec<Value> = log
                .events
                .iter()
                .map(|event| {
                    state = fold(std::mem::take(&mut state), event);
                    projection(&state, &log.connections)
                })
                .collect();
            json!({
                "case": log.case,
                "connections": log.connections,
                "events": log.events.iter().map(WireEvent::from_event).collect::<Vec<_>>(),
                "expected": expected,
            })
        })
        .collect();
    render(&corpus)
}

#[test]
fn the_checked_in_corpus_is_the_one_the_server_fold_writes() {
    assert_fresh(&fixture("fold_parity_corpus.json"), &rendered_corpus());
}
