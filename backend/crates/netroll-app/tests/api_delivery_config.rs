// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for the per-net delivery-config sub-resource: real
//! router, real Postgres (a database of its own), capturing mailer.
//! Asserts status codes, problem+json type slugs, the reveal-once secret
//! lifecycle, ownership refusals, and DB side-effects — never message prose
//! (house TDD rule).

mod support;

use axum::http::StatusCode;
use serde_json::{Value, json};
use support::accounts::sign_in_consent_callsign;
use support::app::{TestApp, test_app};
use support::http::send_json;
use support::nets::create_net;
use support::staff::make_staff;
use uuid::Uuid;

async fn config_row_count(app: &TestApp, id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM net_delivery_configs WHERE definition_id = $1::uuid")
        .bind(id)
        .fetch_one(&app.pool)
        .await
        .expect("count configs")
}

async fn webhook_secret_in_db(app: &TestApp, id: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT webhook_secret FROM net_delivery_configs WHERE definition_id = $1::uuid",
    )
    .bind(id)
    .fetch_optional(&app.pool)
    .await
    .expect("read secret")
    .flatten()
}

#[tokio::test]
async fn owner_sets_targets_and_the_secret_is_revealed_exactly_once() {
    let app = test_app().await;
    let cookie = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let id = create_net(&app, &cookie).await;
    make_staff(&app.pool, &id, &["alerts@example.com", "log@example.org"]).await;

    // Set emails + a valid webhook — 200, secret revealed in THIS response.
    let (status, body) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}/delivery-config"),
        Some(json!({
            "emails": ["Alerts@Example.com", "log@example.org"],
            "webhookUrl": "https://hooks.example.com/net"
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["emails"],
        json!(["alerts@example.com", "log@example.org"]),
        "emails are normalized and round-trip"
    );
    assert_eq!(body["webhookUrl"], "https://hooks.example.com/net");
    assert_eq!(body["webhookSecretSet"], json!(true));
    let revealed = body["webhookSecret"]
        .as_str()
        .expect("the mint-time response reveals the secret")
        .to_owned();
    assert!(!revealed.is_empty());

    // A subsequent GET reports the secret is set but NEVER returns the plaintext.
    let (status, body) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-definitions/{id}/delivery-config"),
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["webhookSecretSet"], json!(true));
    assert!(
        body.get("webhookSecret").is_none() || body["webhookSecret"].is_null(),
        "GET must never carry the plaintext secret"
    );
    assert_eq!(
        body["emails"],
        json!(["alerts@example.com", "log@example.org"])
    );

    // The stored secret matches what was revealed once.
    assert_eq!(
        webhook_secret_in_db(&app, &id).await.as_deref(),
        Some(revealed.as_str())
    );
}

#[tokio::test]
async fn a_disallowed_webhook_is_refused_distinctly_and_persists_no_row() {
    let app = test_app().await;
    let cookie = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let id = create_net(&app, &cookie).await;

    // A cloud-metadata IP literal.
    let (status, meta) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}/delivery-config"),
        Some(json!({ "emails": [], "webhookUrl": "https://169.254.169.254/latest/meta-data/" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(meta["type"], "/errors/delivery-config-invalid");

    // A plain http:// URL — a DIFFERENT reason, a distinct detail.
    let (status, insecure) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}/delivery-config"),
        Some(json!({ "emails": [], "webhookUrl": "http://hooks.example.com/net" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(insecure["type"], "/errors/delivery-config-invalid");
    assert_ne!(
        meta["detail"], insecure["detail"],
        "blocked-address and not-https carry distinct details"
    );
    // No metadata address leaks back in the detail.
    assert!(!meta["detail"].as_str().expect("detail").contains("169.254"));

    // No row was written on either bad save ("no row is written").
    assert_eq!(config_row_count(&app, &id).await, 0);
}

#[tokio::test]
async fn a_non_owner_is_denied_and_a_nonexistent_net_is_404() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let stranger = sign_in_consent_callsign(&app, "stranger@example.com", "k2xyz").await;
    let id = create_net(&app, &owner).await;

    // Owner can read (2xx) — the empty/off shape before any config.
    let (status, body) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-definitions/{id}/delivery-config"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["emails"], json!([]));
    assert_eq!(body["webhookConfigured"], json!(false));
    assert_eq!(body["webhookSecretSet"], json!(false));

    // A non-owner is forbidden on GET/PUT/DELETE (net exists, not theirs → 403).
    for (method, payload) in [
        ("GET", None),
        (
            "PUT",
            Some(json!({ "emails": ["x@example.com"], "webhookUrl": null })),
        ),
        ("DELETE", None),
    ] {
        let (status, body) = send_json(
            app.router(),
            method,
            &format!("/api/net-definitions/{id}/delivery-config"),
            payload,
            Some(&stranger),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{method} by a non-owner is 403"
        );
        assert_eq!(body["type"], "/errors/forbidden");
    }
    // The stranger never wrote a config.
    assert_eq!(config_row_count(&app, &id).await, 0);

    // A net that does not exist is 404 (not 403) for its would-be owner.
    let ghost = Uuid::now_v7();
    let (status, body) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-definitions/{ghost}/delivery-config"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["type"], "/errors/net-definition-not-found");
}

#[tokio::test]
async fn editing_the_url_keeps_the_secret_and_clearing_nulls_it() {
    let app = test_app().await;
    let cookie = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let id = create_net(&app, &cookie).await;

    let set = |url: &'static str| {
        let router = app.router();
        let cookie = cookie.clone();
        let id = id.clone();
        async move {
            send_json(
                router,
                "PUT",
                &format!("/api/net-definitions/{id}/delivery-config"),
                Some(json!({ "emails": [], "webhookUrl": url })),
                Some(&cookie),
            )
            .await
        }
    };

    let (status, first) = set("https://a.example.com/hook").await;
    assert_eq!(status, StatusCode::OK);
    let original_secret = first["webhookSecret"]
        .as_str()
        .expect("first mint")
        .to_owned();

    // Editing the URL does NOT reveal a new secret and does NOT rotate it.
    let (status, second) = set("https://b.example.com/hook").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        second.get("webhookSecret").is_none() || second["webhookSecret"].is_null(),
        "a URL edit reveals no new plaintext"
    );
    assert_eq!(second["webhookSecretSet"], json!(true));
    assert_eq!(
        webhook_secret_in_db(&app, &id).await.as_deref(),
        Some(original_secret.as_str()),
        "the stored secret is unchanged across the URL edit"
    );

    // Clearing the webhook (null URL) nulls the secret.
    let (status, cleared) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}/delivery-config"),
        Some(json!({ "emails": [], "webhookUrl": null })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["webhookSecretSet"], json!(false));
    assert_eq!(webhook_secret_in_db(&app, &id).await, None);

    // Re-adding the webhook mints a NEW secret, distinct from the original.
    let (status, readded) = set("https://c.example.com/hook").await;
    assert_eq!(status, StatusCode::OK);
    let new_secret = readded["webhookSecret"]
        .as_str()
        .expect("re-add mints")
        .to_owned();
    assert_ne!(new_secret, original_secret, "a re-add mints a fresh secret");
}

#[tokio::test]
async fn delete_clears_the_config_and_is_idempotent() {
    let app = test_app().await;
    let cookie = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let id = create_net(&app, &cookie).await;
    make_staff(&app.pool, &id, &["a@example.com"]).await;

    let (status, _) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}/delivery-config"),
        Some(json!({ "emails": ["a@example.com"], "webhookUrl": "https://a.example.com/hook" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(config_row_count(&app, &id).await, 1);

    let (status, _) = send_json(
        app.router(),
        "DELETE",
        &format!("/api/net-definitions/{id}/delivery-config"),
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(config_row_count(&app, &id).await, 0);

    // Idempotent — a second delete is still 204.
    let (status, _) = send_json(
        app.router(),
        "DELETE",
        &format!("/api/net-definitions/{id}/delivery-config"),
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

// --- The Discord destination on the config endpoints -------------

#[tokio::test]
async fn a_discord_url_round_trips_on_the_config_endpoints_and_mints_no_secret() {
    // The read mirrors `webhook_url` exactly.
    let app = test_app().await;
    let cookie = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let id = create_net(&app, &cookie).await;

    let (status, body) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}/delivery-config"),
        Some(json!({
            "emails": [],
            "webhookUrl": null,
            "discordWebhookUrl": "https://discord.com/api/webhooks/12/tok-abc"
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["discordWebhookUrl"],
        "https://discord.com/api/webhooks/12/tok-abc"
    );
    assert_eq!(
        body["webhookSecretSet"],
        json!(false),
        "a Discord destination mints NO HMAC secret — the signature contract does not cover it"
    );
    assert!(
        body.get("webhookSecret").is_none(),
        "and nothing is revealed"
    );
    assert_eq!(
        webhook_secret_in_db(&app, &id).await,
        None,
        "no secret reached storage either"
    );

    // The GET mirrors `webhook_url`'s visibility exactly: returned in the clear
    // to the owner, who supplied it.
    let (status, got) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-definitions/{id}/delivery-config"),
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        got["discordWebhookUrl"],
        "https://discord.com/api/webhooks/12/tok-abc"
    );
}

#[tokio::test]
async fn a_refused_discord_url_names_the_discord_field_and_persists_no_row() {
    // The SAME egress policy as the generic webhook, no host exemption —
    // and a distinct field name in the problem detail, which never echoes the
    // submitted URL.
    let app = test_app().await;
    let cookie = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let id = create_net(&app, &cookie).await;

    for url in [
        "http://discord.com/api/webhooks/12/tok",
        "https://169.254.169.254/api/webhooks/12/tok",
    ] {
        let (status, problem) = send_json(
            app.router(),
            "PUT",
            &format!("/api/net-definitions/{id}/delivery-config"),
            Some(json!({ "emails": [], "webhookUrl": null, "discordWebhookUrl": url })),
            Some(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "refused: {url}");
        let detail = problem["detail"].as_str().expect("a detail");
        assert!(
            detail.starts_with("discord webhook url:"),
            "the detail names the Discord field: {detail}"
        );
        assert!(
            !detail.contains("discord.com")
                && !detail.contains("169.254")
                && !detail.contains("tok"),
            "and never echoes the submitted URL: {detail}"
        );
    }
    assert_eq!(
        config_row_count(&app, &id).await,
        0,
        "validation fails at the boundary — no row is written"
    );
}

#[tokio::test]
async fn a_put_that_omits_the_discord_key_clears_a_configured_destination() {
    // A PUT is a REPLACE, and `DeliveryConfigRequest` is `#[serde(default)]`, so
    // an older client that does not know about `discordWebhookUrl` clears it.
    // That is the same semantics `emails` and `webhookUrl` already have and it
    // is consistent — but it is pinned here rather than left for an owner to
    // discover.
    let app = test_app().await;
    let cookie = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let id = create_net(&app, &cookie).await;
    make_staff(&app.pool, &id, &["a@example.com"]).await;

    let (status, _) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}/delivery-config"),
        Some(json!({
            "emails": [],
            "webhookUrl": null,
            "discordWebhookUrl": "https://discord.com/api/webhooks/12/tok"
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // An old-client body: no `discordWebhookUrl` key at all.
    let (status, body) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}/delivery-config"),
        Some(json!({ "emails": ["a@example.com"] })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["discordWebhookUrl"],
        json!(null),
        "an omitted key clears the destination — a PUT replaces, it does not merge"
    );
}

// --- Only the net's staff may receive its summary ----------------------------

/// PUTs `emails` as the net's whole delivery config and returns the response.
async fn put_emails(app: &TestApp, cookie: &str, id: &str, emails: &[&str]) -> (StatusCode, Value) {
    send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}/delivery-config"),
        Some(json!({ "emails": emails, "webhookUrl": null })),
        Some(cookie),
    )
    .await
}

/// The stored addresses, read back through the API.
async fn stored_emails(app: &TestApp, cookie: &str, id: &str) -> Value {
    let (status, body) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-definitions/{id}/delivery-config"),
        None,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body["emails"].clone()
}

async fn add_co_owner(app: &TestApp, owner: &str, id: &str, callsign: &str) {
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-definitions/{id}/owners"),
        Some(json!({ "callsign": callsign })),
        Some(owner),
    )
    .await;
    assert!(status.is_success(), "add co-owner: {status}");
}

/// Starts a session on `id`, grants `callsign` the logger role on it, and
/// closes it: the grant outlives its session, which is the only state a net
/// with no live session can be in.
async fn grant_on_a_closed_session(app: &TestApp, owner: &str, id: &str, callsign: &str) {
    grant_role_on_a_closed_session(app, owner, id, callsign, "logger").await;
}

/// As [`grant_on_a_closed_session`], for any role the owner may grant.
async fn grant_role_on_a_closed_session(
    app: &TestApp,
    owner: &str,
    id: &str,
    callsign: &str,
    role: &str,
) {
    let (status, session) = send_json(
        app.router(),
        "POST",
        "/api/net-sessions",
        Some(json!({ "definitionId": id })),
        Some(owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let session_id = session["id"].as_str().expect("session id").to_owned();
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/roles"),
        Some(json!({ "callsign": callsign, "role": role })),
        Some(owner),
    )
    .await;
    assert!(status.is_success(), "grant: {status}");
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/close"),
        None,
        Some(owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn an_address_outside_the_nets_staff_is_refused_by_name_and_nothing_is_written() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    // An account of its own is not enough: it must own or staff THIS net.
    sign_in_consent_callsign(&app, "stranger@example.org", "k2xyz").await;
    let id = create_net(&app, &owner).await;
    let (status, _) = put_emails(&app, &owner, &id, &["owner@example.com"]).await;
    assert_eq!(status, StatusCode::OK);

    let (status, problem) = put_emails(
        &app,
        &owner,
        &id,
        &[
            " Outsider@Example.COM ",
            "owner@example.com",
            "stranger@example.org",
        ],
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["type"], "/errors/delivery-recipient-not-staff");
    assert_eq!(
        problem["refusedEmails"],
        json!(["outsider@example.com", "stranger@example.org"]),
        "exactly the outside addresses, normalized, in the order sent"
    );
    assert!(
        !problem
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains('@'),
        "no address travels in detail"
    );
    assert_eq!(
        stored_emails(&app, &owner, &id).await,
        json!(["owner@example.com"]),
        "a refused save writes nothing"
    );
}

#[tokio::test]
async fn every_kind_of_staff_may_receive_the_summary() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    sign_in_consent_callsign(&app, "co-owner@example.com", "k1own").await;
    sign_in_consent_callsign(&app, "logger@example.com", "k1log").await;
    let id = create_net(&app, &owner).await;
    add_co_owner(&app, &owner, &id, "k1own").await;
    grant_on_a_closed_session(&app, &owner, &id, "k1log").await;

    let (status, body) = put_emails(
        &app,
        &owner,
        &id,
        &[
            "owner@example.com",
            "co-owner@example.com",
            "  Logger@Example.COM ",
        ],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["emails"],
        json!([
            "owner@example.com",
            "co-owner@example.com",
            "logger@example.com"
        ])
    );
}

#[tokio::test]
async fn a_participant_grant_does_not_make_an_account_staff() {
    // Participant is the floor every signed-in account already stands on, and
    // an owner can still grant it by name. Only net control, logger and relay
    // grants make staff.
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    sign_in_consent_callsign(&app, "net-control@example.com", "k1ncs").await;
    sign_in_consent_callsign(&app, "relay@example.com", "k1rly").await;
    sign_in_consent_callsign(&app, "participant@example.com", "k1par").await;
    let id = create_net(&app, &owner).await;
    grant_role_on_a_closed_session(&app, &owner, &id, "k1ncs", "net-control").await;
    grant_role_on_a_closed_session(&app, &owner, &id, "k1rly", "relay").await;
    grant_role_on_a_closed_session(&app, &owner, &id, "k1par", "participant").await;
    let granted: Vec<String> = sqlx::query_scalar(
        "SELECT r.role FROM net_session_roles r
           JOIN accounts a ON a.id = r.account_id
          WHERE a.email = 'participant@example.com'",
    )
    .fetch_all(&app.pool)
    .await
    .expect("read the participant's grants");
    assert_eq!(
        granted,
        vec!["participant"],
        "the grant is stored, so the refusal below is the role's and not a missing row's"
    );

    let staff = ["net-control@example.com", "relay@example.com"];
    let (status, body) = put_emails(&app, &owner, &id, &staff).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, problem) = put_emails(
        &app,
        &owner,
        &id,
        &[
            "net-control@example.com",
            "participant@example.com",
            "relay@example.com",
        ],
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["type"], "/errors/delivery-recipient-not-staff");
    assert_eq!(problem["refusedEmails"], json!(["participant@example.com"]));
    assert_eq!(
        stored_emails(&app, &owner, &id).await,
        json!(staff),
        "a refused save writes nothing"
    );
}

#[tokio::test]
async fn a_disabled_or_deleting_co_owners_address_is_refused() {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    sign_in_consent_callsign(&app, "disabled@example.com", "k1dis").await;
    sign_in_consent_callsign(&app, "leaving@example.com", "k1lev").await;
    let id = create_net(&app, &owner).await;
    add_co_owner(&app, &owner, &id, "k1dis").await;
    add_co_owner(&app, &owner, &id, "k1lev").await;
    sqlx::query("UPDATE accounts SET disabled_at = now() WHERE email = 'disabled@example.com'")
        .execute(&app.pool)
        .await
        .expect("disable the account");
    sqlx::query("UPDATE accounts SET deleted_at = now() WHERE email = 'leaving@example.com'")
        .execute(&app.pool)
        .await
        .expect("mark the account deleting");

    let (status, problem) = put_emails(
        &app,
        &owner,
        &id,
        &[
            "owner@example.com",
            "disabled@example.com",
            "leaving@example.com",
        ],
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem["refusedEmails"],
        json!(["disabled@example.com", "leaving@example.com"])
    );
}

#[tokio::test]
async fn a_malformed_address_is_still_the_syntax_refusal_even_beside_an_outside_one() {
    // The syntax check runs before eligibility, so an unparsed string is never
    // echoed back as a refused recipient.
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let id = create_net(&app, &owner).await;

    let (status, problem) =
        put_emails(&app, &owner, &id, &["not-an-email", "outsider@example.com"]).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["type"], "/errors/delivery-config-invalid");
    assert!(problem.get("refusedEmails").is_none());
}
