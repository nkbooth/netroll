// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! A row that is gone when it is needed. The account of a self-delete and the
//! net of an update are gone at the write; a sign-in's account is gone as the
//! write commits. A request cannot time that delete, so a trigger in the test's
//! own database removes the row, and each answer is reached every time.

mod support;

use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use support::accounts::{sign_in, sign_in_consent_callsign, sign_in_token};
use support::app::test_app;
use support::http::send_json;
use support::log_capture::LogCapture;
use support::nets::{create_net, minimal_definition_json};
use tracing::Level;

// Counts the trigger's runs. A sequence, because two of the three writes roll
// back, and a count kept in a table would roll back with them.
const COUNTER: &str = "CREATE SEQUENCE zz_vanished";
const ACCOUNT_GOES: &str = "CREATE FUNCTION zz_vanish() RETURNS trigger LANGUAGE plpgsql AS $$
     BEGIN
         PERFORM nextval('zz_vanished');
         DELETE FROM accounts WHERE id = OLD.id;
         RETURN NULL;
     END $$";
const NET_GOES: &str = "CREATE FUNCTION zz_vanish() RETURNS trigger LANGUAGE plpgsql AS $$
     BEGIN
         PERFORM nextval('zz_vanished');
         DELETE FROM net_definitions WHERE id = OLD.id;
         RETURN NULL;
     END $$";
// In place of the write: the row is deleted and the UPDATE finds nothing.
const AS_THE_ACCOUNT_IS_WRITTEN: &str = "CREATE TRIGGER zz_vanish BEFORE UPDATE ON accounts
     FOR EACH ROW EXECUTE FUNCTION zz_vanish()";
const AS_THE_NET_IS_WRITTEN: &str = "CREATE TRIGGER zz_vanish BEFORE UPDATE ON net_definitions
     FOR EACH ROW EXECUTE FUNCTION zz_vanish()";
// At the write's commit: the write succeeds and the read after it finds nothing.
const AS_THE_ACCOUNT_WRITE_COMMITS: &str = "CREATE CONSTRAINT TRIGGER zz_vanish
     AFTER UPDATE ON accounts DEFERRABLE INITIALLY DEFERRED
     FOR EACH ROW EXECUTE FUNCTION zz_vanish()";

async fn install(pool: &PgPool, function: &'static str, trigger: &'static str) {
    for statement in [COUNTER, function, trigger] {
        sqlx::query(statement)
            .execute(pool)
            .await
            .expect("install the vanishing row");
    }
}

// Without this a test could pass on an answer that never met the missing row.
async fn times_a_row_vanished(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT CASE WHEN is_called THEN last_value ELSE 0 END FROM zz_vanished")
        .fetch_one(pool)
        .await
        .expect("read the counter")
}

#[tokio::test]
async fn deleting_an_account_that_is_gone_by_the_write_is_401() {
    let app = test_app().await;
    let (cookie, _) = sign_in(&app, "op@example.com").await;
    install(&app.pool, ACCOUNT_GOES, AS_THE_ACCOUNT_IS_WRITTEN).await;

    let (status, problem) = send_json(
        app.router(),
        "DELETE",
        "/api/accounts/me",
        None,
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(problem["type"], "/errors/unauthenticated");
    assert_eq!(times_a_row_vanished(&app.pool).await, 1);
}

#[tokio::test]
async fn updating_a_net_that_is_gone_by_the_write_is_404() {
    let app = test_app().await;
    let cookie = sign_in_consent_callsign(&app, "op@example.com", "KA0XXX").await;
    let id = create_net(&app, &cookie).await;
    install(&app.pool, NET_GOES, AS_THE_NET_IS_WRITTEN).await;

    // The scalar fields only: this route refuses a body that carries connections.
    let mut fields = minimal_definition_json();
    fields
        .as_object_mut()
        .expect("an object")
        .remove("connections");
    let (status, problem) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{id}"),
        Some(fields),
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["type"], "/errors/net-definition-not-found");
    assert_eq!(times_a_row_vanished(&app.pool).await, 1);
}

#[tokio::test]
async fn a_sign_in_whose_account_is_gone_after_the_link_is_attached_is_a_logged_500() {
    let app = test_app().await;
    sign_in(&app, "op@example.com").await;
    let token = sign_in_token(&app, json!({ "email": "op@example.com" })).await;
    install(&app.pool, ACCOUNT_GOES, AS_THE_ACCOUNT_WRITE_COMMITS).await;

    let capture = LogCapture::start();
    let (status, problem) = send_json(
        app.router(),
        "POST",
        "/api/sessions",
        Some(json!({ "token": token })),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(problem["type"], "/errors/internal");
    // Named by its class, so the line says a row was missing and not that the
    // database failed.
    let faults: Vec<_> = capture
        .events()
        .into_iter()
        .filter(|event| event.level == Level::ERROR && event.field("class").is_some())
        .collect();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].field("class"), Some("not-found"));
    assert_eq!(times_a_row_vanished(&app.pool).await, 1);
}
