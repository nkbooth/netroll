// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for the consent gate: real
//! router, real Postgres (a database of its own), capturing fake mailer. Asserts
//! status codes, problem+json `type` slugs, and storage effects — never
//! message strings.

mod support;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use netroll_app::middleware::consent::ConsentedAccount;
use netroll_app::middleware::session::require_session;
use netroll_domain::consent::{CURRENT_TERMS_VERSION, ConsentRecord};
use serde_json::json;
use support::accounts::sign_in;
use support::app::test_app;
use support::http::send_json_with_cookie;

#[tokio::test]
async fn me_reports_consent_required_until_recorded_then_never_again() {
    let app = test_app().await;
    let (cookie, session_body) = sign_in(&app, "op@example.com").await;

    // The 201 session body already carries consent status (the verify page
    // branches on it without a second round trip).
    assert_eq!(session_body["consentRequired"], true);
    assert_eq!(session_body["requiredTermsVersion"], CURRENT_TERMS_VERSION);

    // /me is reachable UNCONSENTED (gating it would deadlock the flow) and
    // reports the same status additively — the existing fields unchanged.
    let (status, _, me) =
        send_json_with_cookie(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["email"], "op@example.com");
    assert_eq!(me["consentRequired"], true);
    assert_eq!(me["requiredTermsVersion"], CURRENT_TERMS_VERSION);

    // Record consent to the required version.
    let (status, _, _) = send_json_with_cookie(
        app.router(),
        "POST",
        "/api/consents",
        Some(json!({ "termsVersion": CURRENT_TERMS_VERSION })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Consent recorded → the gate never shows again, including on a
    // brand-new sign-in of the same account.
    let (_, _, me) =
        send_json_with_cookie(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(me["consentRequired"], false);

    let (_, second_body) = sign_in(&app, "op@example.com").await;
    assert_eq!(second_body["consentRequired"], false);
}

#[tokio::test]
async fn recording_consent_is_idempotent_and_server_timestamped() {
    let app = test_app().await;
    let (cookie, _) = sign_in(&app, "op@example.com").await;

    for _ in 0..2 {
        let (status, _, _) = send_json_with_cookie(
            app.router(),
            "POST",
            "/api/consents",
            Some(json!({ "termsVersion": CURRENT_TERMS_VERSION })),
            Some(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "repeat POST stays a success");
    }

    let rows: Vec<(String, Option<chrono::DateTime<chrono::Utc>>)> =
        sqlx::query_as("SELECT terms_version, consented_at FROM account_consents")
            .fetch_all(&app.pool)
            .await
            .expect("read consents");
    assert_eq!(rows.len(), 1, "exactly one row despite the double POST");
    assert_eq!(rows[0].0, CURRENT_TERMS_VERSION);
    assert!(
        rows[0].1.is_some(),
        "consent carries a server-side timestamp"
    );
}

#[tokio::test]
async fn stale_terms_version_is_a_409_mismatch_problem() {
    let app = test_app().await;
    let (cookie, _) = sign_in(&app, "op@example.com").await;

    let (status, _, problem) = send_json_with_cookie(
        app.router(),
        "POST",
        "/api/consents",
        Some(json!({ "termsVersion": "2020-01-01" })),
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["type"], "/errors/consent-version-mismatch");

    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM account_consents")
        .fetch_one(&app.pool)
        .await
        .expect("count consents");
    assert_eq!(rows, 0, "a stale version must not record anything");
}

#[tokio::test]
async fn consent_to_an_older_version_still_gates_through_the_real_api() {
    let app = test_app().await;
    let (cookie, _) = sign_in(&app, "op@example.com").await;

    let account = app
        .state
        .identity
        .accounts
        .find_by_email("op@example.com")
        .await
        .expect("look up account")
        .expect("account exists");

    // Record consent to a version that predates CURRENT_TERMS_VERSION —
    // stale acceptance history must not satisfy today's requirement.
    app.state
        .identity
        .consents
        .record(
            account.id,
            &ConsentRecord {
                terms_version: "2025-01-01".into(),
                consented_at_millis: 0,
            },
        )
        .await
        .expect("seed a stale consent row");

    let (_, _, me) =
        send_json_with_cookie(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(
        me["consentRequired"], true,
        "consent to an older version must not carry forward through the real API"
    );
}

#[tokio::test]
async fn consents_endpoint_requires_a_session() {
    let app = test_app().await;

    let (status, _, problem) = send_json_with_cookie(
        app.router(),
        "POST",
        "/api/consents",
        Some(json!({ "termsVersion": CURRENT_TERMS_VERSION })),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(problem["type"], "/errors/unauthenticated");
}

#[tokio::test]
async fn the_guard_rejects_unconsented_accounts_and_passes_consented_ones() {
    let app = test_app().await;
    let (cookie, _) = sign_in(&app, "op@example.com").await;

    // Test-only gated route: the extractor IS the enforcement seam later
    // stories attach; no production route consumes it yet.
    async fn gated(_account: ConsentedAccount) -> StatusCode {
        StatusCode::OK
    }
    let gated_router = || {
        Router::new()
            .route("/gated", get(gated))
            .route_layer(axum::middleware::from_fn_with_state(
                app.state.clone(),
                require_session,
            ))
            .with_state(app.state.clone())
    };

    let (status, _, problem) =
        send_json_with_cookie(gated_router(), "GET", "/gated", None, Some(&cookie)).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "unconsented account must be refused at the HTTP layer"
    );
    assert_eq!(problem["type"], "/errors/consent-required");

    let (status, _, _) = send_json_with_cookie(
        app.router(),
        "POST",
        "/api/consents",
        Some(json!({ "termsVersion": CURRENT_TERMS_VERSION })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _, _) =
        send_json_with_cookie(gated_router(), "GET", "/gated", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "consented account passes through");
}

#[tokio::test]
async fn sign_out_stays_reachable_for_unconsented_accounts() {
    let app = test_app().await;
    let (cookie, _) = sign_in(&app, "op@example.com").await;

    // Gating sign-out would trap the user at the gate — regression contract.
    let (status, _, _) = send_json_with_cookie(
        app.router(),
        "DELETE",
        "/api/sessions/current",
        None,
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::NO_CONTENT);
}
