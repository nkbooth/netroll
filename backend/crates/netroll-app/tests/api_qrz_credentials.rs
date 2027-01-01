// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for envelope-encrypted QRZ credential storage: real
//! router, real Postgres, capturing fake mailer, and a known injected test KEK.
//! Asserts the write-only surface, the at-rest-encryption invariant (no
//! plaintext in any column), the boot posture with no KEK (503), and the
//! set/replace/clear lifecycle — status codes and slugs, never message strings.

mod support;

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use netroll_adapters::crypto::EnvelopeCipher;
use serde_json::json;
use support::accounts::sign_in_consent;
use support::app::{TestApp, test_app_configured};
use support::callbook::test_kek;
use support::http::send_json;

/// Builds a test app; `with_kek` selects a working cipher (a known test KEK) or
/// the fail-closed no-KEK cipher (the KEK-absent boot posture).
async fn test_app_with_kek(with_kek: bool) -> TestApp {
    let kek = with_kek.then(test_kek);
    test_app_configured(|state| state.with_credential_cipher(Arc::new(EnvelopeCipher::new(kek))))
        .await
}

async fn test_app() -> TestApp {
    test_app_with_kek(true).await
}

/// Whether `needle` appears anywhere in `haystack` as a contiguous subslice.
fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

const CALLSIGN: &str = "W1AW";
const PASSWORD: &str = "topSecretPassphrase99";

#[tokio::test]
async fn put_seals_stores_no_plaintext_and_marks_credentials_set() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/qrz-credentials",
        Some(json!({ "callsign": CALLSIGN, "password": PASSWORD })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // /me now reports the boolean and NO credential value.
    let (status, me) =
        send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["qrzCredentialsSet"], true);
    let serialized = me.to_string();
    assert!(
        !serialized.contains(PASSWORD),
        "the /me body must never carry the password"
    );

    // No stored bytea column contains the plaintext password or callsign.
    let account = app
        .state
        .identity
        .accounts
        .find_by_email("op@example.com")
        .await
        .expect("lookup")
        .expect("account");
    let row: (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) = sqlx::query_as(
        "SELECT wrapped_dek, dek_nonce, credential_ciphertext, credential_nonce
         FROM qrz_credentials WHERE account_id = $1",
    )
    .bind(account.id)
    .fetch_one(&app.pool)
    .await
    .expect("read raw row");
    for column in [&row.0, &row.1, &row.2, &row.3] {
        assert!(
            !bytes_contain(column, PASSWORD.as_bytes()),
            "no stored column may contain the plaintext password"
        );
        assert!(
            !bytes_contain(column, CALLSIGN.as_bytes()),
            "no stored column may contain the plaintext callsign"
        );
    }

    // The stored blob opens back to exactly the submitted credentials.
    let sealed = app
        .state
        .lookup
        .qrz_credentials
        .get(account.id)
        .await
        .expect("get")
        .expect("sealed row");
    let opened = app
        .state
        .lookup
        .credential_cipher
        .open(account.id, &sealed)
        .expect("open round-trips");
    assert_eq!(opened.username.as_str(), CALLSIGN);
    assert_eq!(opened.password.as_str(), PASSWORD);
}

#[tokio::test]
async fn clear_flips_the_flag_and_no_endpoint_ever_returns_the_password() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/qrz-credentials",
        Some(json!({ "callsign": CALLSIGN, "password": PASSWORD })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, me) = send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(me["qrzCredentialsSet"], true);
    assert!(!me.to_string().contains(PASSWORD));

    let (status, _) = send_json(
        app.router(),
        "DELETE",
        "/api/accounts/me/qrz-credentials",
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, me) = send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(me["qrzCredentialsSet"], false, "clear resets the boolean");
    assert!(!me.to_string().contains(PASSWORD));
}

#[tokio::test]
async fn replace_generates_fresh_material_and_keeps_one_row() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    for pw in [PASSWORD, "aCompletelyDifferentPw"] {
        let (status, _) = send_json(
            app.router(),
            "PUT",
            "/api/accounts/me/qrz-credentials",
            Some(json!({ "callsign": CALLSIGN, "password": pw })),
            Some(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    let account = app
        .state
        .identity
        .accounts
        .find_by_email("op@example.com")
        .await
        .expect("lookup")
        .expect("account");
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM qrz_credentials WHERE account_id = $1")
            .bind(account.id)
            .fetch_one(&app.pool)
            .await
            .expect("count");
    assert_eq!(count, 1, "replace keeps the 1:1 row");

    // The current row opens to the SECOND password (fresh DEK/nonce on replace).
    let sealed = app
        .state
        .lookup
        .qrz_credentials
        .get(account.id)
        .await
        .expect("get")
        .expect("row");
    let opened = app
        .state
        .lookup
        .credential_cipher
        .open(account.id, &sealed)
        .expect("open");
    assert_eq!(opened.password.as_str(), "aCompletelyDifferentPw");
}

#[tokio::test]
async fn without_a_kek_put_is_503_crypto_unavailable_but_other_routes_serve() {
    let app = test_app_with_kek(false).await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let (status, problem) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/qrz-credentials",
        Some(json!({ "callsign": CALLSIGN, "password": PASSWORD })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["type"], "/errors/crypto-unavailable");

    // The app still boots and serves every non-QRZ route; nothing was stored.
    let (status, me) =
        send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["qrzCredentialsSet"], false);
    assert_eq!(me["email"], "op@example.com");
}

/// A `tracing` writer that appends every emitted line to a shared buffer, so a
/// test can assert what did (and did not) reach the logs.
#[derive(Clone)]
struct BufferWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for BufferWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .expect("log buffer lock")
            .extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for BufferWriter {
    type Writer = BufferWriter;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

fn emit_capture_probe() {
    tracing::info!("capture probe");
}

#[tokio::test]
async fn the_password_never_appears_in_tracing_output_across_a_full_put() {
    let app = test_app().await;

    // Capture all tracing for this (current-thread) test via a thread-local
    // default subscriber writing into a buffer.
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(BufferWriter(buffer.clone()))
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .finish();
    // tracing-core caches each callsite's interest process-wide when it is first reached. While
    // only one dispatcher has ever been registered it asks the reaching thread's default rather
    // than every live dispatcher, so a sibling test's thread caches "never" and this capture goes
    // blind to that callsite. A second live dispatcher makes registration consult all of them.
    let _second_dispatcher = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let guard = tracing::subscriber::set_default(subscriber);

    // A sibling test's thread has no subscriber of its own; when it is the first to reach a
    // callsite, the capture on this thread must still see that callsite's events.
    std::thread::spawn(emit_capture_probe)
        .join()
        .expect("probe thread");
    emit_capture_probe();

    let cookie = sign_in_consent(&app, "op@example.com").await;
    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/qrz-credentials",
        Some(json!({ "callsign": CALLSIGN, "password": PASSWORD })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    drop(guard);

    let logs =
        String::from_utf8(buffer.lock().expect("log buffer lock").clone()).expect("logs are utf-8");
    assert!(
        logs.contains("capture probe"),
        "a callsite first reached by another thread must still be captured here"
    );
    // The capture is real (the set path emitted its audit line) yet the secret
    // is absent from every line — the redacting Debug + no-body-logging hold.
    assert!(
        logs.contains("qrz credentials set"),
        "the set path must have emitted its audit line (proves the capture is live)"
    );
    assert!(
        !logs.contains(PASSWORD),
        "the submitted password must appear in NO emitted log line"
    );
}

#[tokio::test]
async fn invalid_input_is_422_and_writes_no_row() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    for bad in [
        json!({ "callsign": CALLSIGN, "password": "" }),
        json!({ "callsign": "   ", "password": PASSWORD }),
        json!({ "callsign": CALLSIGN, "password": "x".repeat(129) }),
    ] {
        let (status, problem) = send_json(
            app.router(),
            "PUT",
            "/api/accounts/me/qrz-credentials",
            Some(bad),
            Some(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["type"], "/errors/qrz-credentials-invalid");
    }

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM qrz_credentials")
        .fetch_one(&app.pool)
        .await
        .expect("count");
    assert_eq!(count, 0, "a rejected PUT must not write a row");
}
