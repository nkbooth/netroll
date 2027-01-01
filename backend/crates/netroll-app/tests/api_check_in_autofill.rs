// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for the check-in autofill endpoint
//! `GET /api/net-sessions/{id}/check-in-autofill?callsign=`. Real router, real
//! Postgres, a known-KEK `EnvelopeCipher` and a scripted `FakeEgress` standing
//! in for the callbook. Asserts observable behaviour — auth outcomes, the
//! best-effort empty shape, the callbook fill and the profile override.

mod support;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use axum::http::StatusCode;
use netroll_adapters::crypto::EnvelopeCipher;
use netroll_domain::egress::{Egress, EgressError, EgressRequest, EgressResponse};
use netroll_domain::ports::{BoxFuture, CredentialCipher};
use netroll_domain::qrz::{QrzCredentials, parse_qrz_password, parse_qrz_username};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::accounts::{sign_in_consent, sign_in_consent_callsign};
use support::app::{TestApp, test_app_configured};
use support::callbook::{PASSWORD, Reply, USERNAME, login_ok, qrz_hit, test_kek};
use support::http::send_json;
use support::log_capture;
use support::nets::{create_net, start_session};
use uuid::Uuid;

// --- Scripted, capturing FakeEgress -----------------------------------------

struct FakeEgress {
    queue: Mutex<VecDeque<Reply>>,
    default_ok: Option<(u16, Vec<u8>)>,
    calls: AtomicUsize,
}

impl FakeEgress {
    fn scripted(replies: Vec<Reply>) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(replies.into_iter().collect()),
            default_ok: None,
            calls: AtomicUsize::new(0),
        })
    }

    fn always(status: u16, body: &str) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            default_ok: Some((status, body.as_bytes().to_vec())),
            calls: AtomicUsize::new(0),
        })
    }
}

impl Egress for FakeEgress {
    fn send<'a>(
        &'a self,
        _req: EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, EgressError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.queue.lock().unwrap().pop_front() {
                Some(Reply::Ok(status, body)) => Ok(EgressResponse { status, body }),
                Some(Reply::Err(err)) => Err(err),
                None => match &self.default_ok {
                    Some((status, body)) => Ok(EgressResponse {
                        status: *status,
                        body: body.clone(),
                    }),
                    None => Err(EgressError::Transport(
                        "fake egress: queue exhausted".into(),
                    )),
                },
            }
        })
    }
}

// --- Harness ----------------------------------------------------------------

async fn test_app(egress: Arc<FakeEgress>) -> TestApp {
    test_app_configured(|state| {
        state
            .with_credential_cipher(Arc::new(EnvelopeCipher::new(Some(test_kek()))))
            .with_egress(egress)
    })
    .await
}

async fn account_id_for(pool: &PgPool, email: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM accounts WHERE email = $1")
        .bind(email)
        .fetch_one(pool)
        .await
        .expect("account exists")
}

/// Seals QRZ credentials for `account_id` with the known test KEK so the acting
/// operator's callbook lookup resolves deterministically.
async fn store_credentials(pool: &PgPool, account_id: Uuid) {
    let creds = QrzCredentials {
        username: parse_qrz_username(USERNAME).unwrap(),
        password: parse_qrz_password(PASSWORD).unwrap(),
    };
    let cipher = EnvelopeCipher::new(Some(test_kek()));
    let sealed = cipher.seal(account_id, &creds).expect("seal");
    netroll_adapters::pg::qrz_credentials::QrzCredentialRepo::new(pool.clone())
        .set(account_id, &sealed)
        .await
        .expect("store sealed credentials");
}

async fn set_profile(app: &TestApp, cookie: &str, display_name: &str, location: &str) {
    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(json!({ "displayName": display_name, "location": location })),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

async fn check_in_with(app: &TestApp, cookie: &str, session_id: &str, body: Value) {
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/check-ins"),
        Some(body),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

async fn autofill(
    app: &TestApp,
    cookie: Option<&str>,
    session_id: &str,
    callsign: &str,
) -> (StatusCode, Value) {
    send_json(
        app.router(),
        "GET",
        &format!("/api/net-sessions/{session_id}/check-in-autofill?callsign={callsign}"),
        None,
        cookie,
    )
    .await
}

/// a degraded read names its class and none of the error's text.
#[tokio::test]
async fn a_failed_roster_memory_read_logs_its_class_and_none_of_its_text() {
    let app = test_app(FakeEgress::always(404, "not found")).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    sqlx::query("ALTER TABLE net_definition_roster RENAME TO zz_roster_unreadable")
        .execute(&app.pool)
        .await
        .expect("arranged: the roster-memory read fails");

    let capture = log_capture::LogCapture::start();
    let (status, _) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;

    assert_eq!(
        status,
        StatusCode::OK,
        "the autofill degrades, it does not fail"
    );
    let lines = capture.with_field(tracing::Level::WARN, "class", "query");
    assert_eq!(lines.len(), 1, "one line for the failed read: {lines:#?}");
    assert_eq!(lines[0].field("sqlstate"), Some("42P01"));
    // sqlx's own statement log names the table; the app's lines must not.
    let leaked: Vec<_> = capture
        .events()
        .into_iter()
        .filter(|event| {
            event.target.starts_with("netroll")
                && (event.message.contains("net_definition_roster")
                    || event
                        .fields
                        .values()
                        .any(|v| v.contains("net_definition_roster")))
        })
        .collect();
    assert!(
        leaked.is_empty(),
        "Postgres's message reached the log: {leaked:#?}"
    );
}

// --- Auth outcomes ---------------------------------------------

#[tokio::test]
async fn a_participant_cannot_autofill() {
    let app = test_app(FakeEgress::scripted(vec![])).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let participant = sign_in_consent(&app, "participant@example.com").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = autofill(&app, Some(&participant), &session_id, "AA7BQ").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["type"], "/errors/forbidden");
}

#[tokio::test]
async fn an_unauthenticated_request_is_rejected() {
    let app = test_app(FakeEgress::scripted(vec![])).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, _) = autofill(&app, None, &session_id, "AA7BQ").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn autofill_on_a_missing_session_is_404() {
    let app = test_app(FakeEgress::scripted(vec![])).await;
    let stranger = sign_in_consent(&app, "stranger@example.com").await;
    let missing = Uuid::now_v7();

    let (status, body) = autofill(&app, Some(&stranger), &missing.to_string(), "AA7BQ").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["type"], "/errors/net-session-not-found");
}

// --- Best-effort empty shape ------------------------------------------

#[tokio::test]
async fn a_total_miss_returns_the_empty_shape() {
    // No stored credentials for the acting op ⇒ QRZ skipped; hamcall always 404
    // ⇒ callbook None. No profile owner, no roster ⇒ every source empty.
    let app = test_app(FakeEgress::always(404, "not found")).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = autofill(&app, Some(&owner), &session_id, "K9NEVER").await;
    assert_eq!(status, StatusCode::OK, "a miss is a 200, never an error");
    assert!(body["name"].is_null());
    assert!(body["location"].is_null());
    assert_eq!(
        body["outcome"], "not-found",
        "the callbook answered: no match"
    );
    assert!(body["source"].is_null());
}

#[tokio::test]
async fn a_blank_callsign_is_a_silent_no_op() {
    let app = test_app(FakeEgress::scripted(vec![])).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = autofill(&app, Some(&owner), &session_id, "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["name"].is_null());
    assert!(body["location"].is_null());
    assert_eq!(
        body["outcome"], "not-found",
        "an invalid callsign is never looked up"
    );
    assert!(body["source"].is_null());
}

// --- Callbook fill and profile override ------------------------

#[tokio::test]
async fn a_callbook_hit_with_no_profile_or_roster_returns_the_callbook_values() {
    // Control: with no profile owner and no roster memory, the
    // callbook (QRZ) values are what fills the autofill.
    let app = test_app(FakeEgress::scripted(vec![login_ok(), qrz_hit()])).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let owner_id = account_id_for(&app.pool, "owner@example.com").await;
    store_credentials(&app.pool, owner_id).await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "FRED LLOYD");
    assert_eq!(body["location"], "SCOTTSDALE, AZ");
    assert_eq!(body["outcome"], "found");
    assert_eq!(body["source"], "qrz");
}

/// Each request builds its own lookup service, so what one request learned
/// reaches the next only through the parts the services share.
#[tokio::test]
async fn a_second_request_for_a_callsign_is_answered_without_asking_the_callbook_again() {
    let egress = FakeEgress::scripted(vec![login_ok(), qrz_hit()]);
    let app = test_app(egress.clone()).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    store_credentials(
        &app.pool,
        account_id_for(&app.pool, "owner@example.com").await,
    )
    .await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (_, first) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;
    assert_eq!(first["source"], "qrz", "arranged: the callbook answered");
    let asked = egress.calls.load(Ordering::SeqCst);
    let (_, second) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;

    assert_eq!(second, first);
    assert_eq!(egress.calls.load(Ordering::SeqCst), asked);
}

#[tokio::test]
async fn a_second_request_reuses_the_qrz_session_the_first_one_opened() {
    let egress = FakeEgress::scripted(vec![login_ok(), qrz_hit(), qrz_hit()]);
    let app = test_app(egress.clone()).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    store_credentials(
        &app.pool,
        account_id_for(&app.pool, "owner@example.com").await,
    )
    .await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (_, first) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;
    assert_eq!(first["source"], "qrz", "arranged: the callbook answered");
    // Another callsign, so the result cache cannot answer for the session.
    let (_, second) = autofill(&app, Some(&owner), &session_id, "K1ABC").await;

    assert_eq!(second["source"], "qrz", "the lookup needed no new login");
    assert_eq!(
        egress.calls.load(Ordering::SeqCst),
        3,
        "one login and two lookups"
    );
}

#[tokio::test]
async fn a_profile_overrides_the_callbook_values() {
    // The looked-up callsign's OWNER account has a populated NetRoll
    // profile whose values differ from the callbook. The profile wins.
    let app = test_app(FakeEgress::scripted(vec![login_ok(), qrz_hit()])).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let owner_id = account_id_for(&app.pool, "owner@example.com").await;
    store_credentials(&app.pool, owner_id).await;

    // A DIFFERENT account owns AA7BQ and has a profile.
    let fred = sign_in_consent_callsign(&app, "fred@example.com", "aa7bq").await;
    set_profile(&app, &fred, "Profile Fred", "Profile City, ZZ").await;

    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["name"], "Profile Fred",
        "the owner's profile overrides the callbook name"
    );
    assert_eq!(
        body["location"], "Profile City, ZZ",
        "the owner's profile overrides the callbook location"
    );
    assert_eq!(body["outcome"], "found");
    assert_eq!(body["source"], "profile");
}

#[tokio::test]
async fn roster_memory_beats_the_callbook_for_this_net() {
    // End-to-end slice: a returning station remembered by THIS net's
    // roster-memory beats the external callbook, with no profile owner present.
    let app = test_app(FakeEgress::scripted(vec![login_ok(), qrz_hit()])).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let owner_id = account_id_for(&app.pool, "owner@example.com").await;
    store_credentials(&app.pool, owner_id).await;
    let definition_id = create_net(&app, &owner).await;

    // Session 1: commit a remembered identity for AA7BQ, then close.
    let session1 = start_session(&app, &owner, &definition_id).await;
    check_in_with(
        &app,
        &owner,
        &session1,
        json!({ "callsign": "AA7BQ", "name": "Remembered Fred", "location": "Remembered City" }),
    )
    .await;
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session1}/close"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Session 2 of the SAME definition: the roster memory beats the callbook.
    let session2 = start_session(&app, &owner, &definition_id).await;
    let (status, body) = autofill(&app, Some(&owner), &session2, "AA7BQ").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Remembered Fred");
    assert_eq!(body["location"], "Remembered City");
    assert_eq!(body["outcome"], "found");
    assert_eq!(body["source"], "roster-memory");
}

#[tokio::test]
async fn a_grid_only_callbook_answer_names_no_source() {
    // The preview shows a name and a location only, so a callbook record that
    // offers nothing but a grid gives the bar nothing to attribute: the late
    // fill uses that grid, the preview's body stays as it always was.
    let grid_only = Reply::Ok(
        200,
        br#"<QRZDatabase xmlns="http://xmldata.qrz.com"><Callsign>
            <call>AA7BQ</call><grid>DM32af</grid>
            </Callsign><Session><Key>SECRETKEY789ABCDEF</Key></Session></QRZDatabase>"#
            .to_vec(),
    );
    let app = test_app(FakeEgress::scripted(vec![login_ok(), grid_only])).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let owner_id = account_id_for(&app.pool, "owner@example.com").await;
    store_credentials(&app.pool, owner_id).await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["name"].is_null());
    assert!(body["location"].is_null());
    assert_eq!(body["outcome"], "not-found");
    assert!(
        body["source"].is_null(),
        "a grid-only answer has no preview source"
    );
    assert!(
        body.get("grid").is_none(),
        "the preview never carries a grid"
    );
}

// --- Outcome when the callbook cannot answer ------------------------------

#[tokio::test]
async fn an_unavailable_callbook_with_nothing_else_is_unavailable() {
    // No credentials ⇒ hamcall only; an empty script ⇒ the egress errors.
    let app = test_app(FakeEgress::scripted(vec![])).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an unavailable callbook is still a 200"
    );
    assert!(body["name"].is_null());
    assert_eq!(body["outcome"], "unavailable");
    assert!(body["source"].is_null());
}

#[tokio::test]
async fn a_profile_name_is_found_while_the_callbook_is_unavailable() {
    let app = test_app(FakeEgress::scripted(vec![])).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let fred = sign_in_consent_callsign(&app, "fred@example.com", "aa7bq").await;
    set_profile(&app, &fred, "Profile Fred", "Profile City, ZZ").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Profile Fred");
    assert_eq!(
        body["outcome"], "found",
        "a merged answer outranks the callbook"
    );
    assert_eq!(body["source"], "profile");
}

// --- No name/location leaks into logs ---------------------------------

#[derive(Clone)]
struct BufWriter(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for BufWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BufWriter {
    type Writer = BufWriter;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

static LOG_BUF: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();

fn install_log_capture() -> Arc<Mutex<Vec<u8>>> {
    LOG_BUF
        .get_or_init(|| {
            let buf = Arc::new(Mutex::new(Vec::new()));
            let subscriber = tracing_subscriber::fmt()
                .with_writer(BufWriter(buf.clone()))
                .with_max_level(tracing::Level::DEBUG)
                .finish();
            let _ = tracing::subscriber::set_global_default(subscriber);
            buf
        })
        .clone()
}

#[tokio::test]
async fn the_autofill_path_never_logs_name_or_location() {
    // Sentinel name/location cross the wire in the JSON body but must
    // never appear in emitted logs. Distinctive sentinels so a parallel test in
    // this binary cannot pollute the assertion.
    let buf = install_log_capture();

    let app = test_app(FakeEgress::always(404, "not found")).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let fred = sign_in_consent_callsign(&app, "fred@example.com", "aa7bq").await;
    set_profile(&app, &fred, "ZzSentinelNameZz", "ZzSentinelLocZz").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;

    let (status, body) = autofill(&app, Some(&owner), &session_id, "AA7BQ").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "ZzSentinelNameZz", "returned in the body");

    let logged = String::from_utf8_lossy(&buf.lock().unwrap()).into_owned();
    assert!(
        !logged.contains("ZzSentinelNameZz"),
        "the operator name must never be logged"
    );
    assert!(
        !logged.contains("ZzSentinelLocZz"),
        "the operator location must never be logged"
    );
}
