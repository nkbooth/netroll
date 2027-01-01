// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for callsign reservation & change: real
//! router, real Postgres (a database of its own), capturing fake mailer. This
//! route is the first production consumer of the `ConsentedAccount` guard.
//! Asserts status codes and problem+json `type` slugs, never
//! message strings (house TDD rule).

mod support;

use axum::http::StatusCode;
use netroll_adapters::pg::sessions::SessionRepo;
use netroll_domain::auth::hash_token;
use netroll_domain::consent::{CURRENT_TERMS_VERSION, ConsentRecord};
use serde_json::json;
use support::accounts::sign_in_consent;
use support::app::{TestApp, test_app};
use support::http::send_json_with_cookie;
use uuid::Uuid;

/// Mirrors the private constant in `netroll_app::http` — the wire cookie
/// name is a fixed contract, not an implementation detail worth exposing
/// just for tests.
const SESSION_COOKIE: &str = "__Host-netroll-session";

/// Fabricates a live session for `account_id` bypassing the normal
/// magic-link flow (needed to model states — like an unverified email —
/// that the real flow cannot produce). Returns the session cookie pair.
async fn mint_session_cookie(app: &TestApp, account_id: Uuid) -> String {
    let raw = *Uuid::now_v7().as_bytes();
    let mut raw32 = [0u8; 32];
    raw32[..16].copy_from_slice(&raw);
    raw32[16..].copy_from_slice(&raw);
    let hash = hash_token(&raw32);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as u64;
    SessionRepo::new(app.pool.clone())
        .insert(account_id, hash, now, now + 60 * 60 * 1000)
        .await
        .expect("insert session directly");

    use base64::Engine;
    let wire = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw32);
    format!("{SESSION_COOKIE}={wire}")
}

#[tokio::test]
async fn setting_a_callsign_normalizes_and_the_change_persists() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let (status, _, body) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "w1aw/p" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["callsign"], "W1AW");

    let (_, _, me) =
        send_json_with_cookie(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(me["callsign"], "W1AW", "a subsequent GET /me agrees");
}

#[tokio::test]
async fn malformed_callsign_is_a_400_with_a_reason_specific_detail() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let (status_a, _, problem_a) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "ABC" })), // no separator digit
        Some(&cookie),
    )
    .await;
    assert_eq!(status_a, StatusCode::BAD_REQUEST);
    assert_eq!(problem_a["type"], "/errors/callsign-invalid");
    let detail_a = problem_a["detail"]
        .as_str()
        .expect("detail is a non-empty string")
        .to_owned();
    assert!(!detail_a.is_empty());

    let (status_b, _, problem_b) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "" })), // empty
        Some(&cookie),
    )
    .await;
    assert_eq!(status_b, StatusCode::BAD_REQUEST);
    assert_eq!(problem_b["type"], "/errors/callsign-invalid");
    let detail_b = problem_b["detail"]
        .as_str()
        .expect("detail is a non-empty string")
        .to_owned();
    assert!(!detail_b.is_empty());

    assert_ne!(
        detail_a, detail_b,
        "distinct rejection reasons must carry distinct detail text"
    );
}

#[tokio::test]
async fn reserving_a_callsign_held_by_another_account_is_a_409_taken_problem() {
    let app = test_app().await;
    let cookie_a = sign_in_consent(&app, "a@example.com").await;
    let cookie_b = sign_in_consent(&app, "b@example.com").await;

    let (status, _, _) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "W1AW" })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, problem) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "W1AW" })),
        Some(&cookie_b),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["type"], "/errors/callsign-taken");
}

#[tokio::test]
async fn changing_a_callsign_frees_it_for_another_account_through_the_real_api() {
    let app = test_app().await;
    let cookie_a = sign_in_consent(&app, "a@example.com").await;
    let cookie_b = sign_in_consent(&app, "b@example.com").await;

    let (status, _, _) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "W1AW" })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "K1ABC" })),
        Some(&cookie_a),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["callsign"], "K1ABC");

    let (status, _, body) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "W1AW" })),
        Some(&cookie_b),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "W1AW was freed by A's change and must be reusable by B"
    );
    assert_eq!(body["callsign"], "W1AW");
}

#[tokio::test]
async fn unauthenticated_put_is_401() {
    let app = test_app().await;

    let (status, _, problem) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "W1AW" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(problem["type"], "/errors/unauthenticated");
}

#[tokio::test]
async fn signed_in_but_unconsented_account_is_403_consent_required() {
    let app = test_app().await;

    // Sign in WITHOUT recording consent — this route is the first
    // production consumer of the `ConsentedAccount` extractor.
    let (status, _, _) = send_json_with_cookie(
        app.router(),
        "POST",
        "/api/magic-links",
        Some(json!({ "email": "op@example.com" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let token = app
        .mailer
        .last_link()
        .split_once("token=")
        .expect("link carries a token")
        .1
        .to_owned();
    let (status, set_cookie, _) = send_json_with_cookie(
        app.router(),
        "POST",
        "/api/sessions",
        Some(json!({ "token": token })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let cookie = set_cookie
        .expect("201 sets the session cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned();

    let (status, _, problem) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "W1AW" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(problem["type"], "/errors/consent-required");
}

#[tokio::test]
async fn unverified_email_is_403_email_unverified() {
    let app = test_app().await;

    // Test-only setup: every real magic-link account is verified by
    // construction, so this state is modeled by a direct row insert
    // (security review H-2's defensive posture).
    let account_id = Uuid::now_v7();
    sqlx::query("INSERT INTO accounts (id, email) VALUES ($1, $2)")
        .bind(account_id)
        .bind("unverified@example.com")
        .execute(&app.pool)
        .await
        .expect("seed unverified account");
    app.state
        .identity
        .consents
        .record(
            account_id,
            &ConsentRecord {
                terms_version: CURRENT_TERMS_VERSION.into(),
                consented_at_millis: 0,
            },
        )
        .await
        .expect("record consent so only the email-verified gate is under test");

    let cookie = mint_session_cookie(&app, account_id).await;

    let (status, _, problem) = send_json_with_cookie(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "W1AW" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(problem["type"], "/errors/email-unverified");
}

#[tokio::test]
async fn no_callsign_is_no_regression_on_me_or_sign_out() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let (status, _, me) =
        send_json_with_cookie(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        me["callsign"].is_null(),
        "an account without a callsign still reads null, never an error"
    );

    let (status, _, _) = send_json_with_cookie(
        app.router(),
        "DELETE",
        "/api/sessions/current",
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "no existing route gains a callsign requirement"
    );
}
