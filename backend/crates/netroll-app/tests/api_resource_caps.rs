// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for resource caps, the net-creation rate
//! limiter, and bot mitigation on net creation: real router, real Postgres
//! (a database of its own), capturing fake mailer. Asserts status codes, problem+json
//! `type` slugs, and DB side-effects (row counts) — never message prose
//! (house TDD rule).

mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use netroll_app::bot_mitigation::BotMitigation;
use netroll_app::config::resolve_bot_mitigation_secret;
use netroll_app::http::rate_limit::SESSION_START_BURST;
use serde_json::{Value, json};
use support::accounts::{open_session, record_consent, reserve_callsign, sign_in_token};
use support::app::{TestApp, test_app_configured};
use support::bot_mitigation::{BOT_SECRET_RAW, human_form_token};
use support::http::send_json;
use tower::ServiceExt;

impl TestApp {
    /// Number of `net_definitions` rows (any archival state) — the witness that
    /// a rejected/dropped create wrote NO row.
    async fn net_rows(&self) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM net_definitions")
            .fetch_one(&self.pool)
            .await
            .expect("count nets")
    }

    /// Number of owner rows for a net — the witness that a refused add-owner
    /// wrote NO row.
    async fn owner_rows(&self, net_id: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM net_definition_owners WHERE net_definition_id = $1::uuid",
        )
        .bind(net_id)
        .fetch_one(&self.pool)
        .await
        .expect("count owners")
    }
}

/// Signs in, consents, and reserves a callsign — the full gate net creation
/// requires. Returns the session cookie.
async fn sign_in_consent_callsign(app: &TestApp, email: &str, callsign: &str) -> String {
    // Carry a valid human form token so the sign-in succeeds even when the
    // instance has bot mitigation enabled (ignored when disabled).
    let request = json!({ "email": email, "formToken": human_form_token(), "hpField": "" });
    let token = sign_in_token(app, request).await;
    let (cookie, _) = open_session(app, &token).await;
    record_consent(app, &cookie).await;
    reserve_callsign(app, &cookie, callsign).await;
    cookie
}

fn definition_json(title: &str) -> Value {
    json!({
        "title": title,
        "connections": [
            { "kind": "hf", "plannedFrequencyHz": 14_230_000, "band": "20m", "mode": "ssb" }
        ],
        "netCategory": "traffic",
        "netType": "open",
    })
}

// ---- Max nets per user ----------------------------------------------

#[tokio::test]
async fn creating_past_the_net_cap_is_a_409_with_no_row_and_archiving_frees_a_slot() {
    // Non-default cap of 2 (enforced value is the configured one).
    let app = test_app_configured(|s| s.with_resource_caps(2, 5)).await;
    let cookie = sign_in_consent_callsign(&app, "capped@example.com", "W1CAP").await;

    // Two creates succeed (at the cap).
    let mut ids = Vec::new();
    for n in 0..2 {
        let (status, body) = send_json(
            app.router(),
            "POST",
            "/api/net-definitions",
            Some(definition_json(&format!("Net {n}"))),
            Some(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "create {n} within cap");
        ids.push(body["id"].as_str().expect("id").to_owned());
    }
    assert_eq!(app.net_rows().await, 2);

    // The third create is refused with the specific 409 and writes NO row.
    let (status, problem) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(definition_json("Net over cap")),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["type"], "/errors/max-nets-per-user-reached");
    assert_eq!(app.net_rows().await, 2, "no row written past the cap");

    // Archiving one active net frees a slot: the next create succeeds.
    let (status, _) = send_json(
        app.router(),
        "DELETE",
        &format!("/api/net-definitions/{}", ids[0]),
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(definition_json("Net after archive")),
        Some(&cookie),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "archiving a net frees a cap slot"
    );
}

// ---- Net-creation rate limiter → 429 -----------------------------------

#[tokio::test]
async fn net_creation_past_the_burst_is_a_429_with_retry_after() {
    // A high cap so the LIMITER (burst 12), not the cap, is what fires.
    let app = test_app_configured(|s| s.with_resource_caps(100, 5)).await;
    let cookie = sign_in_consent_callsign(&app, "flood@example.com", "W1FLD").await;

    // The burst of 12 passes.
    for n in 0..12 {
        let request = Request::builder()
            .method("POST")
            .uri("/api/net-definitions")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, &cookie)
            .body(Body::from(
                definition_json(&format!("Burst {n}")).to_string(),
            ))
            .expect("build");
        let status = app.router().oneshot(request).await.expect("route").status();
        assert_eq!(status, StatusCode::CREATED, "create {n} within the burst");
    }

    // The next create is throttled: 429 + Retry-After.
    let request = Request::builder()
        .method("POST")
        .uri("/api/net-definitions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &cookie)
        .body(Body::from(definition_json("Over burst").to_string()))
        .expect("build");
    let response = app.router().oneshot(request).await.expect("route");
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(
        response.headers().get(header::RETRY_AFTER).is_some(),
        "429 must carry Retry-After"
    );
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let problem: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(problem["type"], "/errors/rate-limited");
}

// ---- Session-start rate limiter → 429 -----------------------------------

/// Creates one net as `cookie` and returns its id.
async fn create_one_net(app: &TestApp, cookie: &str, title: &str) -> String {
    let (status, body) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(definition_json(title)),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    body["id"].as_str().expect("id").to_owned()
}

fn start_request(cookie: &str, definition_id: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/net-sessions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(
            json!({ "definitionId": definition_id }).to_string(),
        ))
        .expect("build")
}

async fn session_rows(app: &TestApp, definition_id: &str) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM net_sessions WHERE definition_id = $1::uuid")
        .bind(definition_id)
        .fetch_one(&app.pool)
        .await
        .expect("count sessions")
}

#[tokio::test]
async fn session_start_past_the_per_account_burst_is_a_429_with_no_row() {
    let app = test_app_configured(|s| s).await;
    let owner = sign_in_consent_callsign(&app, "starter@example.com", "W1STR").await;
    let definition_id = create_one_net(&app, &owner, "Busy Net").await;

    // The burst is admitted. Each run is closed so the one-live-per-definition
    // 409 cannot be what refuses the next start.
    for n in 0..SESSION_START_BURST {
        let response = app
            .router()
            .oneshot(start_request(&owner, &definition_id))
            .await
            .expect("route");
        assert_eq!(
            response.status(),
            StatusCode::CREATED,
            "start {n} within the burst"
        );
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("body");
        let body: Value = serde_json::from_slice(&bytes).expect("json");
        let session_id = body["id"].as_str().expect("session id");
        let (status, _) = send_json(
            app.router(),
            "POST",
            &format!("/api/net-sessions/{session_id}/close"),
            None,
            Some(&owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "close {n}");
    }

    // The literal boundary holds here, unlike on a fast-refill governor: one
    // cell replenishes every 20 minutes, so none can arrive mid-test.
    let response = app
        .router()
        .oneshot(start_request(&owner, &definition_id))
        .await
        .expect("route");
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after: u64 = response
        .headers()
        .get(header::RETRY_AFTER)
        .expect("429 must carry Retry-After")
        .to_str()
        .expect("ascii")
        .parse()
        .expect("Retry-After is whole seconds");
    assert!(
        (20 * 60 - 60..=20 * 60).contains(&retry_after),
        "the wait is at most one replenish period: {retry_after}"
    );
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let problem: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(problem["type"], "/errors/rate-limited");
    // `session_events.session_id` references `net_sessions`, so no row also
    // means no `session.started` event.
    assert_eq!(
        session_rows(&app, &definition_id).await,
        i64::from(SESSION_START_BURST),
        "a refused start writes no session row"
    );

    // Keyed per account: another owner on the same app still starts.
    let other = sign_in_consent_callsign(&app, "neighbour@example.com", "W1NBR").await;
    let other_net = create_one_net(&app, &other, "Neighbour Net").await;
    let response = app
        .router()
        .oneshot(start_request(&other, &other_net))
        .await
        .expect("route");
    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "a different account has its own session-start bucket"
    );
}

#[tokio::test]
async fn a_refused_start_still_spends_a_cell_and_the_bucket_is_the_accounts_not_the_nets() {
    let app = test_app_configured(|s| s).await;
    let owner = sign_in_consent_callsign(&app, "prober@example.com", "W1PRB").await;
    let own_net = create_one_net(&app, &owner, "Own Net").await;
    let second_net = create_one_net(&app, &owner, "Second Net").await;
    let stranger = sign_in_consent_callsign(&app, "stranger@example.com", "W1STG").await;
    let strangers_net = create_one_net(&app, &stranger, "Strangers Net").await;
    let missing_net = "018f0000-0000-7000-8000-00000000dead";

    // One start of each refused kind, one admitted, then already-live refusals
    // up to the burst. The limiter is consulted before the definition is read,
    // so every one of them spends a cell.
    let mut expected = vec![
        (missing_net, StatusCode::NOT_FOUND),
        (strangers_net.as_str(), StatusCode::FORBIDDEN),
        (own_net.as_str(), StatusCode::CREATED),
    ];
    while expected.len() < SESSION_START_BURST as usize {
        expected.push((own_net.as_str(), StatusCode::CONFLICT));
    }
    for (n, (definition_id, status)) in expected.iter().enumerate() {
        let response = app
            .router()
            .oneshot(start_request(&owner, definition_id))
            .await
            .expect("route");
        assert_eq!(response.status(), *status, "start {n} within the burst");
    }

    // A net this account has never started: a per-definition key would admit it.
    let response = app
        .router()
        .oneshot(start_request(&owner, &second_net))
        .await
        .expect("route");
    assert_eq!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "refused starts spent the account's cells, whichever net they named"
    );
    let retry_after: u64 = response
        .headers()
        .get(header::RETRY_AFTER)
        .expect("429 must carry Retry-After")
        .to_str()
        .expect("ascii")
        .parse()
        .expect("whole seconds");
    assert!(
        (20 * 60 - 60..=20 * 60).contains(&retry_after),
        "the hint is the limiter's own wait, one replenish period: {retry_after}"
    );
    assert_eq!(session_rows(&app, &second_net).await, 0);
}

// ---- Max owners per net ---------------------------------------------

#[tokio::test]
async fn adding_past_the_owner_cap_is_a_409_and_a_reexisting_owner_is_idempotent() {
    // Owner cap of 2: the creator plus one more, then the third distinct
    // add is refused.
    let app = test_app_configured(|s| s.with_resource_caps(100, 2)).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "W1OWN").await;
    // Two more accounts holding callsigns (an add-owner target must resolve).
    sign_in_consent_callsign(&app, "co1@example.com", "W1AAA").await;
    sign_in_consent_callsign(&app, "co2@example.com", "W1BBB").await;

    let (status, body) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(definition_json("Co-owned")),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let net_id = body["id"].as_str().expect("id").to_owned();
    assert_eq!(
        app.owner_rows(&net_id).await,
        1,
        "creator is the sole owner"
    );

    // Add a second owner — reaches the cap of 2.
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-definitions/{net_id}/owners"),
        Some(json!({ "callsign": "W1AAA" })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(app.owner_rows(&net_id).await, 2);

    // A third DISTINCT owner is refused with the specific 409 and no row.
    let (status, problem) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-definitions/{net_id}/owners"),
        Some(json!({ "callsign": "W1BBB" })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["type"], "/errors/max-owners-per-net-reached");
    assert_eq!(
        app.owner_rows(&net_id).await,
        2,
        "no owner row past the cap"
    );

    // Re-adding an EXISTING owner at the cap is a 200 no-op (adds nothing).
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-definitions/{net_id}/owners"),
        Some(json!({ "callsign": "W1AAA" })),
        Some(&owner),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "re-add of an existing owner is allowed"
    );
    assert_eq!(
        app.owner_rows(&net_id).await,
        2,
        "idempotent re-add adds no row"
    );
}

// ---- Bot mitigation on net creation ---------------------------------

async fn bot_mitigated_caps_app() -> TestApp {
    test_app_configured(|state| {
        let secret = resolve_bot_mitigation_secret(Some(BOT_SECRET_RAW.into()))
            .expect("a long-enough secret resolves")
            .expect("a set secret enables mitigation");
        state
            .with_resource_caps(100, 5)
            .with_bot_mitigation(BotMitigation::with_secret(secret))
    })
    .await
}

#[tokio::test]
async fn bot_mitigation_drops_a_filled_honeypot_net_create_with_no_row() {
    let app = bot_mitigated_caps_app().await;
    let cookie = sign_in_consent_callsign(&app, "botnet@example.com", "W1BOT").await;

    let mut body = definition_json("Spam net");
    body["formToken"] = json!(human_form_token());
    body["hpField"] = json!("http://spam.example");
    let (status, resp) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(body),
        Some(&cookie),
    )
    .await;

    // Success-shaped 201 (same schema — carries an id), but NO row persisted.
    assert_eq!(status, StatusCode::CREATED);
    assert!(resp["id"].is_string(), "response is success-shaped");
    assert_eq!(app.net_rows().await, 0, "a dropped create writes no row");
}

#[tokio::test]
async fn bot_mitigation_lets_a_valid_human_net_create_through() {
    let app = bot_mitigated_caps_app().await;
    let cookie = sign_in_consent_callsign(&app, "humannet@example.com", "W1HUM").await;

    let mut body = definition_json("Real net");
    body["formToken"] = json!(human_form_token());
    body["hpField"] = json!("");
    let (status, resp) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(body),
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(app.net_rows().await, 1, "a human create persists a row");
    // The persisted net is retrievable by its real id (proving it is not the
    // fabricated body).
    let id = resp["id"].as_str().expect("id");
    let (status, _) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-definitions/{id}"),
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the created net is retrievable");
}
