// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for the CSV & ADIF session export: real
//! router, real Postgres (a database of its own), capturing mailer. Asserts status
//! codes, response headers, and the raw file bytes' STRUCTURE (header row,
//! neutralized cells, ADIF framing) — never message prose (house TDD rule).

mod support;

use axum::http::{HeaderMap, StatusCode, header};
use serde_json::{Value, json};
use support::accounts::sign_in_consent_callsign;
use support::app::{TestApp, test_app};
use support::http::{send_bytes, send_json};
use support::nets::{create_net, grant, start_session};

/// Issues a raw (non-JSON) request and returns the status, response headers, and
/// the raw body bytes — the file-download path the export endpoint serves.
async fn get_bytes(
    app: &TestApp,
    uri: &str,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    send_bytes(app.router(), "GET", uri, None, cookie).await
}

async fn check_in_status(app: &TestApp, cookie: &str, session_id: &str, body: Value) -> StatusCode {
    send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/check-ins"),
        Some(body),
        Some(cookie),
    )
    .await
    .0
}

async fn close_session(app: &TestApp, cookie: &str, session_id: &str) {
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/close"),
        None,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

fn content_type(headers: &HeaderMap) -> String {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

fn content_disposition(headers: &HeaderMap) -> String {
    headers
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

// --- CSV -------------------------------------------------------

// One CSV record split on RFC-4180 rules, so a quoted comma is data and a row
// carrying one still lines up with the header.
fn split_csv_record(record: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut quoted = false;
    let mut chars = record.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                fields.last_mut().expect("a field").push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(String::new()),
            other => fields.last_mut().expect("a field").push(other),
        }
    }
    fields
}

// The cell of data row `row` under the header column `column`. Found by name,
// never by number: a column inserted ahead of a hard-coded index shifts it onto
// a neighbour, and an assertion on an empty cell then passes against the wrong one.
fn csv_cell(csv: &str, row: usize, column: &str) -> String {
    let header = split_csv_record(csv.lines().next().expect("a header row"));
    let at = header
        .iter()
        .position(|name| name == column)
        .unwrap_or_else(|| panic!("{column} is a column: {header:?}"));
    split_csv_record(csv.lines().nth(row).expect("a data row"))
        .into_iter()
        .nth(at)
        .unwrap_or_else(|| panic!("row {row} has a {column} cell"))
}

#[tokio::test]
async fn owner_downloads_a_csv_with_the_header_and_a_roster_row() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    assert_eq!(
        check_in_status(&app, &owner, &session_id, json!({ "callsign": "n1cck" })).await,
        StatusCode::CREATED
    );
    close_session(&app, &owner, &session_id).await;

    let (status, headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=csv"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type(&headers), "text/csv; charset=utf-8");
    assert!(
        content_disposition(&headers).starts_with("attachment;"),
        "csv export is an attachment download"
    );
    let body = String::from_utf8(bytes).expect("csv is utf-8");
    let mut lines = body.lines();
    assert_eq!(
        lines.next().expect("header"),
        // `outcomes`, after `worked`, is each round's outcome, oldest first;
        // `worked` stays as the any-round answer beside it.
        //
        // `via` is the LABEL of the way in this station arrived on — beside the
        // notes, before the timestamp. Empty for a check-in nobody recorded a
        // way in for, which is a different fact from the ADIF-export connection
        // and is never filled in from it.
        //
        // `relayed_by` names WHICH STATION passed that station's traffic — a
        // separate column because it is a separate fact, and one the operator's
        // own log keeps even though ADIF has no tag for it and the public page
        // never shows it. Empty means NOT RELAYED, and it is never borrowed from
        // `entering_operator`, which names the account that typed the row.
        "callsign,name,location,grid,source,entering_operator,signal_report,staying,precedence,traffic,worked,outcomes,notes,public_note,via,relayed_by,checked_in_at"
    );
    let row = lines.next().expect("a roster row");
    // The single check-in appears; the entering operator resolves to the owner's
    // callsign (staff-entered), proving the accounts lookup wired through.
    assert!(
        row.starts_with("N1CCK,"),
        "roster row for the check-in: {row}"
    );
    assert!(
        row.contains(",staff,W1AW,"),
        "entering operator resolves to the owner callsign: {row}"
    );
}

#[tokio::test]
async fn the_csv_and_adif_exports_carry_a_recorded_grid_end_to_end() {
    // The grid the operator recorded reaches the exported
    // bytes — CSV cell and ADIF <GRIDSQUARE> — through the real handler, fold
    // and serializer, not just the pure `to_csv` unit test.
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    assert_eq!(
        check_in_status(
            &app,
            &owner,
            &session_id,
            json!({ "callsign": "n1cck", "location": "Hartford CT", "grid": "fn31PR" })
        )
        .await,
        StatusCode::CREATED
    );
    // A second station with NO grid, so the empty-cell claim is really exercised.
    assert_eq!(
        check_in_status(&app, &owner, &session_id, json!({ "callsign": "w9xyz" })).await,
        StatusCode::CREATED
    );
    close_session(&app, &owner, &session_id).await;

    let (status, _headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=csv"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(bytes).expect("csv is utf-8");
    let mut lines = body.lines().skip(1);
    let with_grid = lines.next().expect("the grid-bearing row");
    assert!(
        with_grid.starts_with("N1CCK,,Hartford CT,FN31pr,staff,"),
        "the canonical grid rides its own cell after location: {with_grid}"
    );
    let without_grid = lines.next().expect("the grid-less row");
    assert!(
        without_grid.starts_with("W9XYZ,,,,staff,"),
        "an absent grid is an EMPTY cell, never \"None\": {without_grid}"
    );

    let (status, _headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=adif"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let adif = String::from_utf8(bytes).expect("adif is utf-8");
    assert!(
        adif.contains("<GRIDSQUARE:6>FN31pr"),
        "the grid rides the ADIF record: {adif}"
    );
    assert_eq!(
        adif.matches("<GRIDSQUARE:").count(),
        1,
        "only the grid-bearing station emits the tag: {adif}"
    );
}

#[tokio::test]
async fn a_formula_injection_field_is_neutralized_in_the_raw_csv_bytes() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    // A hostile name/location beginning with spreadsheet-formula characters.
    assert_eq!(
        check_in_status(
            &app,
            &owner,
            &session_id,
            json!({ "callsign": "n1cck", "name": "=cmd|calc", "location": "+ping" })
        )
        .await,
        StatusCode::CREATED
    );
    close_session(&app, &owner, &session_id).await;

    let (status, _headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=csv"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(bytes).expect("csv is utf-8");
    // The neutralizing apostrophe is present in the raw bytes so a spreadsheet
    // cannot evaluate the cell as a formula.
    assert!(
        body.contains(",'=cmd|calc,"),
        "name cell neutralized: {body}"
    );
    assert!(
        body.contains(",'+ping,"),
        "location cell neutralized: {body}"
    );
}

// --- ADIF ------------------------------------------------------------

#[tokio::test]
async fn owner_downloads_a_valid_adif_document() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    assert_eq!(
        check_in_status(&app, &owner, &session_id, json!({ "callsign": "n1cck" })).await,
        StatusCode::CREATED
    );
    close_session(&app, &owner, &session_id).await;

    let (status, headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=adif"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type(&headers), "text/plain; charset=utf-8");
    assert!(content_disposition(&headers).contains(".adi"));
    let body = String::from_utf8(bytes).expect("adif is utf-8");
    assert!(body.contains("<EOH>"), "header terminated by EOH");
    assert!(body.contains("<EOR>"), "one record terminated by EOR");
    assert!(body.contains("<CALL:"), "the record carries a CALL field");
    // The 20m/ssb definition maps to real ADIF band/mode enums.
    // band/mode/FREQ are the session's POSITION-ZERO CONNECTION's — the
    // top-level snapshot fields they used to be read from no longer exist, so
    // this assertion is what proves the export followed them across.
    assert!(body.contains("<BAND:3>20m"));
    assert!(body.contains("<MODE:3>SSB"));
    assert!(
        body.contains("<FREQ:5>14.23"),
        "FREQ comes from the connection, not from a retired session column: {body}"
    );
}

#[tokio::test]
async fn an_adif_export_finds_the_rf_way_in_even_when_it_is_not_first() {
    // Both ADIF call sites once took
    // `connections.first()`, so a net whose owner leads with EchoLink and lists
    // HF SECOND exported no BAND, no MODE and no FREQ — discarding an RF
    // connection that genuinely exists — and still answered 200 with a `.adi`
    // most logbook software rejects. Position zero is the way the owner leads
    // with; it is not "the radio way", and the browser's own presenter
    // (`rfConnection`) has always searched for the first RF entry rather than
    // assuming position zero.
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let version: i64 = {
        let (status, body) = send_json(
            app.router(),
            "GET",
            &format!("/api/net-definitions/{definition_id}"),
            None,
            Some(&owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        body["definitionVersion"].as_i64().expect("version")
    };
    let (status, body) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{definition_id}/connections"),
        Some(json!({
            "expectedDefinitionVersion": version,
            "connections": [
                { "kind": "echolink", "node": "12345" },
                { "kind": "hf", "plannedFrequencyHz": 14_230_000, "band": "20m", "mode": "ssb" }
            ]
        })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "connection replace: {body}");

    let session_id = start_session(&app, &owner, &definition_id).await;
    assert_eq!(
        check_in_status(&app, &owner, &session_id, json!({ "callsign": "n1cck" })).await,
        StatusCode::CREATED
    );
    close_session(&app, &owner, &session_id).await;

    let (status, _headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=adif"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(bytes).expect("adif is utf-8");
    assert!(
        body.contains("<BAND:3>20m"),
        "the RF way in is at position ONE and still describes the QSO: {body}"
    );
    assert!(body.contains("<MODE:3>SSB"), "{body}");
    assert!(body.contains("<FREQ:5>14.23"), "{body}");
}

/// The id of the net's position-zero connection, read from the definition the
/// session snapshot was frozen from (the snapshot keeps the definition's ids).
async fn first_connection_id(app: &TestApp, cookie: &str, definition_id: &str) -> String {
    let (status, body) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-definitions/{definition_id}"),
        None,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body["connections"][0]["id"]
        .as_str()
        .expect("connection id")
        .to_owned()
}

/// The fixture shape: one station checked in over HF, the net QSYs
/// 14.230 → 14.250 on that same connection, a second station checks in over it.
/// Only a move BETWEEN two check-ins separates the frozen, the live and the
/// correct answer — a never-moving fixture is green under all three.
async fn closed_session_with_a_qsy_between_two_check_ins(app: &TestApp, owner: &str) -> String {
    let definition_id = create_net(app, owner).await;
    let hf = first_connection_id(app, owner, &definition_id).await;
    let session_id = start_session(app, owner, &definition_id).await;
    let via = json!({ "kind": "connection", "connectionId": hf });
    assert_eq!(
        check_in_status(
            app,
            owner,
            &session_id,
            json!({ "callsign": "n1cck", "via": via })
        )
        .await,
        StatusCode::CREATED
    );
    let (status, body) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/frequency"),
        Some(json!({ "connectionId": hf, "operatingFrequency": "14.250" })),
        Some(owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        check_in_status(
            app,
            owner,
            &session_id,
            json!({ "callsign": "w1abc", "via": via })
        )
        .await,
        StatusCode::CREATED
    );
    close_session(app, owner, &session_id).await;
    session_id
}

#[tokio::test]
async fn an_adif_export_stamps_each_qso_with_the_frequency_it_was_worked_on() {
    // If the net changes frequency after traffic is passed, the worked
    // stations should not change. This file reaches LoTW and QRZ and cannot be
    // recalled.
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let session_id = closed_session_with_a_qsy_between_two_check_ins(&app, &owner).await;

    let (status, _headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=adif"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(bytes).expect("adif is utf-8");
    let records: Vec<&str> = body
        .split("<EOR>")
        .filter(|record| record.contains("<CALL:"))
        .collect();
    assert_eq!(records.len(), 2, "two QSO records: {body}");
    let (before_move, after_move) = (records[0], records[1]);
    assert!(before_move.contains("<CALL:5>N1CCK"), "{before_move}");
    assert!(after_move.contains("<CALL:5>W1ABC"), "{after_move}");
    assert!(
        before_move.contains("<FREQ:5>14.23"),
        "the pre-move QSO keeps the frequency it was worked on: {before_move}"
    );
    assert!(
        after_move.contains("<FREQ:5>14.25"),
        "the post-move QSO carries the frequency the net moved to: {after_move}"
    );
    // BAND is the owner's token on both and is not re-derived.
    assert!(before_move.contains("<BAND:3>20m") && after_move.contains("<BAND:3>20m"));
}

#[tokio::test]
async fn a_csv_exports_via_cell_names_the_frequency_the_station_was_worked_on() {
    // The CSV half. The `via` column embeds the frequency for
    // an RF way in, so a label resolved against the net's FINAL set tells a
    // pre-QSY station it was worked on a frequency it never used.
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let session_id = closed_session_with_a_qsy_between_two_check_ins(&app, &owner).await;

    let (status, _headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=csv"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(bytes).expect("csv is utf-8");
    let (before_move, after_move) = (csv_cell(&body, 1, "via"), csv_cell(&body, 2, "via"));
    assert_ne!(
        before_move, after_move,
        "two stations either side of a QSY must not read the same frequency"
    );
    assert_eq!(before_move, "HF — 14.230 MHz");
    assert_eq!(after_move, "HF — 14.250 MHz");
}

// Sends one roll-call command with the roll seq the previous answer carried,
// and returns the owner summary it answers with.
async fn roll_call(
    app: &TestApp,
    cookie: &str,
    session_id: &str,
    verb: &str,
    roll_seq: &Value,
    mut body: Value,
) -> Value {
    body["expectedRollSeq"] = roll_seq.clone();
    let (status, summary) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/{verb}"),
        Some(body.clone()),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{verb} {body}: {summary}");
    summary
}

fn check_in_id(summary: &Value, callsign: &str) -> String {
    summary["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .find(|e| e["callsign"] == callsign)
        .and_then(|e| e["checkInId"].as_str())
        .unwrap_or_else(|| panic!("{callsign} is on the roster: {summary}"))
        .to_owned()
}

#[tokio::test]
async fn a_two_round_session_exports_each_stations_outcome_per_round() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    for call in ["w1aaa", "w1bbb"] {
        assert_eq!(
            check_in_status(&app, &owner, &session_id, json!({ "callsign": call })).await,
            StatusCode::CREATED
        );
    }
    let (status, summary) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-sessions/{session_id}"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (a, b) = (
        check_in_id(&summary, "W1AAA"),
        check_in_id(&summary, "W1BBB"),
    );

    // Round 1: A is worked, B does not answer. Round 2: only B is called, and
    // is worked. Each command answers with the roll seq the next one expects.
    let steps = [
        (
            "advance",
            json!({ "outcome": "worked", "from": null, "to": a }),
        ),
        (
            "advance",
            json!({ "outcome": "worked", "from": a, "to": b }),
        ),
        (
            "advance",
            json!({ "outcome": "no-answer", "from": b, "to": null }),
        ),
        ("start-round", json!({})),
        (
            "advance",
            json!({ "outcome": "worked", "from": null, "to": b }),
        ),
        (
            "advance",
            json!({ "outcome": "worked", "from": b, "to": null }),
        ),
    ];
    let mut summary = summary;
    for (verb, body) in steps {
        summary = roll_call(&app, &owner, &session_id, verb, &summary["rollSeq"], body).await;
    }
    assert_eq!(summary["round"], 2, "the walk really reached round 2");
    close_session(&app, &owner, &session_id).await;

    let (status, _headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=csv"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(bytes).expect("csv is utf-8");
    assert_eq!(csv_cell(&body, 1, "callsign"), "W1AAA");
    assert_eq!(csv_cell(&body, 1, "worked"), "true");
    assert_eq!(
        csv_cell(&body, 1, "outcomes"),
        "1:worked",
        "worked in round 1 and not called in round 2"
    );
    assert_eq!(csv_cell(&body, 2, "callsign"), "W1BBB");
    assert_eq!(csv_cell(&body, 2, "worked"), "true");
    assert_eq!(
        csv_cell(&body, 2, "outcomes"),
        "1:no-answer 2:worked",
        "the round in progress at close is included"
    );
}

#[tokio::test]
async fn an_internet_only_nets_adif_omits_band_mode_and_freq_rather_than_inventing_them() {
    // The other half, and the case that must stay true: a net with NO RF
    // way in has no band, no mode and no frequency, and ADIF omits a tag whose
    // value it has no equivalent for rather than emitting an empty one.
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let version: i64 = {
        let (status, body) = send_json(
            app.router(),
            "GET",
            &format!("/api/net-definitions/{definition_id}"),
            None,
            Some(&owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        body["definitionVersion"].as_i64().expect("version")
    };
    let (status, body) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{definition_id}/connections"),
        Some(json!({
            "expectedDefinitionVersion": version,
            "connections": [
                { "kind": "echolink", "node": "12345" },
                { "kind": "dmr", "talkgroup": "31337", "network": "Brandmeister" }
            ]
        })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "connection replace: {body}");

    let session_id = start_session(&app, &owner, &definition_id).await;
    assert_eq!(
        check_in_status(&app, &owner, &session_id, json!({ "callsign": "n1cck" })).await,
        StatusCode::CREATED
    );
    close_session(&app, &owner, &session_id).await;

    let (status, _headers, bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=adif"),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(bytes).expect("adif is utf-8");
    assert!(body.contains("<CALL:"), "the QSO is still exported: {body}");
    for tag in ["<BAND:", "<MODE:", "<FREQ:"] {
        assert!(
            !body.contains(tag),
            "{tag} is omitted, never emitted empty: {body}"
        );
    }
}

// --- Authorization ---------------------------------------------------

#[tokio::test]
async fn a_logger_is_denied_export_with_403() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    let logger = sign_in_consent_callsign(&app, "logger@example.com", "n1ale").await;
    grant(&app, &owner, &session_id, "n1ale", "logger").await;

    for format in ["csv", "adif"] {
        let (status, _headers, bytes) = get_bytes(
            &app,
            &format!("/api/net-sessions/{session_id}/export?format={format}"),
            Some(&logger),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "logger denied {format}");
        // A denied export returns no file body — the problem+json is not a file.
        let body = String::from_utf8(bytes).expect("utf-8");
        assert!(!body.contains("<EOH>"));
        assert!(!body.contains("callsign,name,location"));
    }
}

#[tokio::test]
async fn a_participant_is_denied_export_with_403() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    // A signed-in, consented, callsign-holding but ungranted account: Participant.
    let participant = sign_in_consent_callsign(&app, "participant@example.com", "n1ale").await;

    let (status, _headers, _bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=csv"),
        Some(&participant),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_missing_session_is_404_before_the_403_authz_check() {
    let app = test_app().await;
    // A callsign-holding account that owns nothing; the session id does not exist.
    let stranger = sign_in_consent_callsign(&app, "stranger@example.com", "n1ale").await;
    let missing = uuid::Uuid::now_v7();
    let (status, _headers, _bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{missing}/export?format=csv"),
        Some(&stranger),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_unauthenticated_export_is_401() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, _headers, _bytes) = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=csv"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_absent_or_unknown_format_is_400() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    for uri in [
        format!("/api/net-sessions/{session_id}/export"),
        format!("/api/net-sessions/{session_id}/export?format=xlsx"),
    ] {
        // ApiError::Validation maps to 400 in this codebase's problem+json layer.
        let (status, _headers, _bytes) = get_bytes(&app, &uri, Some(&owner)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "bad format {uri}");
    }
}

// Keep the pool handle used so the harness struct field is not dead in some
// configurations (the DB side-effect assertions above already read via HTTP).
#[tokio::test]
async fn export_reads_do_not_mutate_the_session_row() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    close_session(&app, &owner, &session_id).await;

    let last_seq_before: i64 =
        sqlx::query_scalar("SELECT last_seq FROM net_sessions WHERE id = $1")
            .bind(uuid::Uuid::parse_str(&session_id).unwrap())
            .fetch_one(&app.pool)
            .await
            .expect("last_seq");

    let _ = get_bytes(
        &app,
        &format!("/api/net-sessions/{session_id}/export?format=adif"),
        Some(&owner),
    )
    .await;

    let last_seq_after: i64 = sqlx::query_scalar("SELECT last_seq FROM net_sessions WHERE id = $1")
        .bind(uuid::Uuid::parse_str(&session_id).unwrap())
        .fetch_one(&app.pool)
        .await
        .expect("last_seq");
    assert_eq!(last_seq_before, last_seq_after, "export is a pure read");
}
