// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Signing an account in, one step at a time and all the way to a callsign.

use axum::http::StatusCode;
use netroll_domain::consent::CURRENT_TERMS_VERSION;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::app::TestApp;
use super::http::{send_json, send_raw, set_cookie};

/// Asks for a sign-in link with `request` as the body and returns its token.
pub async fn sign_in_token(app: &TestApp, request: Value) -> String {
    let links_before = app.mailer.links().len();
    let (status, _) = send_json(
        app.router(),
        "POST",
        "/api/magic-links",
        Some(request),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    // A capped or dropped request also answers 202, and the last link would
    // then be the previous caller's, already used.
    assert_eq!(
        app.mailer.links().len(),
        links_before + 1,
        "a sign-in must send exactly one link"
    );
    token_from_link(&app.mailer.last_link())
}

/// The token a mailed link carries.
pub fn token_from_link(link: &str) -> String {
    link.split_once("token=")
        .expect("link carries a token")
        .1
        .to_owned()
}

/// Opens a session with `token`: its cookie and the account it answered with.
pub async fn open_session(app: &TestApp, token: &str) -> (String, Value) {
    let (status, headers, account) = send_raw(
        app.router(),
        "POST",
        "/api/sessions",
        Some(json!({ "token": token })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let cookie = set_cookie(&headers)
        .expect("201 sets the session cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned();
    (cookie, account)
}

/// Accepts the current terms for the signed-in account.
pub async fn record_consent(app: &TestApp, cookie: &str) {
    let (status, _) = send_json(
        app.router(),
        "POST",
        "/api/consents",
        Some(json!({ "termsVersion": CURRENT_TERMS_VERSION })),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

/// Reserves `callsign` for the signed-in, consented account.
pub async fn reserve_callsign(app: &TestApp, cookie: &str, callsign: &str) {
    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": callsign })),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

/// Signs `email` in: the session cookie and the account.
pub async fn sign_in(app: &TestApp, email: &str) -> (String, Value) {
    let token = sign_in_token(app, json!({ "email": email })).await;
    open_session(app, &token).await
}

/// Signs `email` in: the session cookie and the account's id.
pub async fn sign_in_with_id(app: &TestApp, email: &str) -> (String, String) {
    let (cookie, account) = sign_in(app, email).await;
    let id = account["id"].as_str().expect("account id").to_owned();
    (cookie, id)
}

/// Signs `email` in and accepts the terms.
pub async fn sign_in_consent(app: &TestApp, email: &str) -> String {
    let (cookie, _) = sign_in(app, email).await;
    record_consent(app, &cookie).await;
    cookie
}

/// Signs `email` in, accepts the terms and reserves `callsign`: the whole gate
/// a net owner passes.
pub async fn sign_in_consent_callsign(app: &TestApp, email: &str, callsign: &str) -> String {
    let cookie = sign_in_consent(app, email).await;
    reserve_callsign(app, &cookie, callsign).await;
    cookie
}

/// The id of the account holding `callsign`.
pub async fn account_id(pool: &PgPool, callsign: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM accounts WHERE callsign = upper($1)")
        .bind(callsign)
        .fetch_one(pool)
        .await
        .expect("account id by callsign")
}
