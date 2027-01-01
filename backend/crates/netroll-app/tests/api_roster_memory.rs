// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for the roster-memory prefill: the additive
//! name/location on the check-in add path, and the staff-gated,
//! definition-scoped lookup endpoint. Real router, real Postgres
//! (a database of its own), capturing fake mailer. Asserts status codes, problem+json
//! `type` slugs, and folded/looked-up state — never message prose.

mod support;

use axum::http::StatusCode;
use serde_json::{Value, json};
use support::accounts::{sign_in_consent, sign_in_consent_callsign};
use support::app::{TestApp, test_app};
use support::http::send_json;
use support::nets::{create_net, grant, start_session};

/// Adds a check-in with an optional name/location body, returning the folded
/// summary. Used to prove the add path carries the identity fields.
async fn check_in_answer(
    app: &TestApp,
    cookie: &str,
    session_id: &str,
    body: Value,
) -> (StatusCode, Value) {
    send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/check-ins"),
        Some(body),
        Some(cookie),
    )
    .await
}

fn entry<'a>(summary: &'a Value, callsign: &str) -> &'a Value {
    summary["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .find(|e| e["callsign"] == callsign)
        .expect("the entry")
}

async fn lookup(
    app: &TestApp,
    cookie: Option<&str>,
    session_id: &str,
    callsign: &str,
) -> (StatusCode, Value) {
    send_json(
        app.router(),
        "GET",
        &format!("/api/net-sessions/{session_id}/roster-memory?callsign={callsign}"),
        None,
        cookie,
    )
    .await
}

// --- add path carries name/location -----------------------------------------

#[tokio::test]
async fn a_check_in_committed_with_name_and_location_shows_them_on_the_roster() {
    // The prefilled identity committed at add time is persisted on the
    // roster entry (folded), not just at edit time.
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, summary) = check_in_answer(
        &app,
        &owner,
        &session_id,
        json!({ "callsign": "W1AW", "name": "Maria", "location": "Hartford, CT" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let e = entry(&summary, "W1AW");
    assert_eq!(e["name"], "Maria");
    assert_eq!(e["location"], "Hartford, CT");
}

// --- lookup endpoint --------------------------------------------------------

#[tokio::test]
async fn a_returning_station_is_remembered_across_sessions_of_the_same_definition() {
    // Add + close in session 1 → the lookup in a LATER session of the same
    // definition returns the remembered name/location (the two-session invariant).
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;

    let session1 = start_session(&app, &owner, &definition_id).await;
    let (status, _) = check_in_answer(
        &app,
        &owner,
        &session1,
        json!({ "callsign": "W1AW", "name": "Maria", "location": "Hartford, CT" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session1}/close"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // A NEW session of the SAME definition prefills the returning station.
    let session2 = start_session(&app, &owner, &definition_id).await;
    let (status, body) = lookup(&app, Some(&owner), &session2, "W1AW").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Maria");
    assert_eq!(body["location"], "Hartford, CT");
}

#[tokio::test]
async fn a_lookup_miss_returns_an_empty_result_not_an_error() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = lookup(&app, Some(&owner), &session_id, "K9NEVER").await;
    assert_eq!(status, StatusCode::OK, "a miss is a 200, never an error");
    assert!(body["name"].is_null());
    assert!(body["location"].is_null());
}

#[tokio::test]
async fn a_lowercase_callsign_normalizes_and_still_hits() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    let (status, _) = check_in_answer(
        &app,
        &owner,
        &session_id,
        json!({ "callsign": "W1AW", "name": "Maria" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // The caller sends the raw (lowercase) callsign; parse_callsign normalizes
    // it to the stored form so the lookup still hits.
    let (status, body) = lookup(&app, Some(&owner), &session_id, "w1aw").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Maria");
}

#[tokio::test]
async fn a_logger_may_look_up_but_a_participant_may_not() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let logger = sign_in_consent_callsign(&app, "logger@example.com", "w2bcd").await;
    let participant = sign_in_consent(&app, "participant@example.com").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    grant(&app, &owner, &session_id, "w2bcd", "logger").await;

    // A Logger holds LogCheckIn → may prefill.
    let (status, _) = lookup(&app, Some(&logger), &session_id, "W1AW").await;
    assert_eq!(status, StatusCode::OK);

    // A Participant does NOT prefill (that is the self-check-in path) → 403.
    let (status, body) = lookup(&app, Some(&participant), &session_id, "W1AW").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["type"], "/errors/forbidden");
}

#[tokio::test]
async fn a_lookup_on_a_missing_session_is_404_before_403() {
    let app = test_app().await;
    let _owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let stranger = sign_in_consent(&app, "stranger@example.com").await;
    let missing = uuid::Uuid::now_v7();

    let (status, body) = lookup(&app, Some(&stranger), &missing.to_string(), "W1AW").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["type"], "/errors/net-session-not-found");
}

#[tokio::test]
async fn the_lookup_requires_a_session_and_is_not_a_public_route() {
    // No cookie → 401 (the endpoint sits on the session-gated tree, never the
    // public account-less router).
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, _) = lookup(&app, None, &session_id, "W1AW").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_lookup_never_returns_another_definitions_memory() {
    // A callsign remembered on definition A must not surface for a
    // session of definition B — the definition is the scope boundary.
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let def_a = create_net(&app, &owner).await;
    // A second definition needs a distinct title (unique per owner is not
    // required, but start a fresh net for clarity).
    let (status, body) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(json!({
            "title": "Evening ARES Net",
            "connections": [
                { "kind": "hf", "plannedFrequencyHz": 7_200_000, "band": "40m", "mode": "ssb" }
            ],
            "netCategory": "emergency",
            "netType": "open"
        })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let def_b = body["id"].as_str().expect("definition B id").to_owned();

    let session_a = start_session(&app, &owner, &def_a).await;
    let (status, _) = check_in_answer(
        &app,
        &owner,
        &session_a,
        json!({ "callsign": "W1AW", "name": "Maria" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // A session of definition B must NOT see A's memory for the same callsign.
    let session_b = start_session(&app, &owner, &def_b).await;
    let (status, body) = lookup(&app, Some(&owner), &session_b, "W1AW").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["name"].is_null(),
        "definition B must not see definition A's remembered identity"
    );
}
