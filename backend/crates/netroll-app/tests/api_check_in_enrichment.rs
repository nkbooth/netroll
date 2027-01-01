// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop tests for the late callbook fill: after `POST …/check-ins`, a
//! background task fills the entry's empty fields and appends
//! `checkin.enriched`. Real router, real Postgres, a scripted `FakeEgress`
//! behind a gate so a test can act between the add and the answer, and the
//! enrichment sink so every "no enrichment" case is a reported decision.

mod support;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::ops::Deref;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use futures_util::StreamExt;
use netroll_adapters::crypto::EnvelopeCipher;
use netroll_app::enrichment::{EnrichmentOutcome, EnrichmentReport};
use netroll_app::http::api_router;
use netroll_app::http::rate_limit::LookupRateLimiter;
use netroll_app::lookup::LookupCache;
use netroll_domain::egress::{Egress, EgressError, EgressRequest, EgressResponse};
use netroll_domain::ports::{BoxFuture, CredentialCipher};
use netroll_domain::qrz::{QrzCredentials, parse_qrz_password, parse_qrz_username};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::accounts::sign_in_consent_callsign;
use support::app::{TestApp, test_app_configured};
use support::callbook::{PASSWORD, Reply, SESSION_KEY, USERNAME, login_ok, qrz_hit, test_kek};
use support::clock::{FakeClock, wall_now_millis};
use support::http::send_json;
use support::nets::{create_net, start_session};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;
use uuid::Uuid;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

// --- Scripted, gated, counting FakeEgress -----------------------------------

/// Replays `queue` in order, then `default_ok` (or a transport error when
/// there is none). While held, every send waits at the gate, so a test can
/// add, then act on the entry or the session, then release and read the sink.
struct FakeEgress {
    queue: Mutex<VecDeque<Reply>>,
    default_ok: Option<(u16, Vec<u8>)>,
    calls: AtomicUsize,
    gate: watch::Sender<bool>,
}

impl FakeEgress {
    fn new(replies: Vec<Reply>, default_ok: Option<(u16, Vec<u8>)>) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(replies.into_iter().collect()),
            default_ok,
            calls: AtomicUsize::new(0),
            gate: watch::channel(false).0,
        })
    }

    fn scripted(replies: Vec<Reply>) -> Arc<Self> {
        Self::new(replies, None)
    }

    fn always(status: u16, body: &str) -> Arc<Self> {
        Self::new(Vec::new(), Some((status, body.as_bytes().to_vec())))
    }

    /// `replies` first, then `status`/`body` for every later send.
    fn scripted_then(replies: Vec<Reply>, status: u16, body: &str) -> Arc<Self> {
        Self::new(replies, Some((status, body.as_bytes().to_vec())))
    }

    fn hold(&self) {
        self.gate.send_replace(true);
    }

    fn release(&self) {
        self.gate.send_replace(false);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Egress for FakeEgress {
    fn send<'a>(
        &'a self,
        _req: EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, EgressError>> {
        Box::pin(async move {
            let mut open = self.gate.subscribe();
            open.wait_for(|held| !*held)
                .await
                .expect("the gate outlives every send");
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.queue.lock().expect("queue").pop_front() {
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

// --- Canned callbook bodies --------------------------------------------------

/// A QRZ record whose name is over the check-in bound and whose grid has a bad
/// length; only its location can pass the boundary.
fn qrz_hit_with_overlong_name_and_bad_grid() -> Reply {
    let fname = "F".repeat(70);
    Reply::Ok(
        200,
        format!(
            r#"<QRZDatabase xmlns="http://xmldata.qrz.com"><Callsign>
            <call>AA7BQ</call><fname>{fname}</fname><name>LLOYD</name>
            <addr2>SCOTTSDALE</addr2><state>AZ</state><grid>DM3</grid>
            </Callsign><Session><Key>{SESSION_KEY}</Key></Session></QRZDatabase>"#
        )
        .into_bytes(),
    )
}

/// A hamcall hit: name "FRED LLOYD", location "SCOTTSDALE, AZ", no grid.
const HAMCALL_HIT: &str = r#"{"callsign":"AA7BQ","first_name":"FRED","last_name":"LLOYD",
    "city":"SCOTTSDALE","state":"AZ"}"#;

/// A hamcall record carrying a name and nothing else.
const HAMCALL_NAME_ONLY: &str = r#"{"callsign":"K1ABC","first_name":"ADA","last_name":"LOVELACE"}"#;

fn hamcall(body: &str) -> Reply {
    Reply::Ok(200, body.as_bytes().to_vec())
}

// --- Harness ----------------------------------------------------------------

/// [`TestApp`] with what each enrichment reported.
struct EnrichmentApp {
    app: TestApp,
    sink: Arc<Mutex<Vec<EnrichmentReport>>>,
}

impl Deref for EnrichmentApp {
    type Target = TestApp;

    fn deref(&self) -> &TestApp {
        &self.app
    }
}

impl TestApp {
    /// Binds a real server for the WebSocket tests, sharing the `AppState` so
    /// the handler's publish reaches these sockets.
    async fn spawn_server(&self) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let router = api_router(self.state.clone());
        tokio::spawn(async move {
            axum::serve(listener, router.into_make_service())
                .await
                .expect("serve");
        });
        addr
    }
}

async fn test_app_with(
    egress: Option<Arc<FakeEgress>>,
    limiter: Option<LookupRateLimiter>,
) -> EnrichmentApp {
    let sink = Arc::new(Mutex::new(Vec::new()));
    let app = test_app_configured(|state| {
        let mut state = state
            .with_credential_cipher(Arc::new(EnvelopeCipher::new(Some(test_kek()))))
            .with_enrichment_sink_for_tests(sink.clone());
        if let Some(egress) = egress {
            state = state.with_egress(egress);
        }
        if let Some(limiter) = limiter {
            state = state.with_lookup_limiter_for_tests(Arc::new(limiter));
        }
        state
    })
    .await;
    EnrichmentApp { app, sink }
}

async fn test_app(egress: Arc<FakeEgress>) -> EnrichmentApp {
    test_app_with(Some(egress), None).await
}

async fn account_id_for(pool: &PgPool, email: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM accounts WHERE email = $1")
        .bind(email)
        .fetch_one(pool)
        .await
        .expect("account exists")
}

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

async fn set_profile(app: &TestApp, cookie: &str, fields: Value) {
    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(fields),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

/// An owner on a live net of their own: the common opening of these tests.
async fn owner_with_live_session(app: &TestApp) -> (String, String) {
    let owner = sign_in_consent_callsign(app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(app, &owner).await;
    let session_id = start_session(app, &owner, &definition_id).await;
    (owner, session_id)
}

fn roster_entry<'a>(summary: &'a Value, callsign: &str) -> &'a Value {
    summary["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .find(|row| row["callsign"] == callsign)
        .unwrap_or_else(|| panic!("{callsign} is on the roster: {summary}"))
}

/// Adds a check-in and returns its id.
async fn check_in_with(app: &TestApp, cookie: &str, session_id: &str, body: Value) -> Uuid {
    let callsign = body["callsign"]
        .as_str()
        .expect("the body names a callsign")
        .to_uppercase();
    let (status, summary) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/check-ins"),
        Some(body),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id = roster_entry(&summary, &callsign)["checkInId"]
        .as_str()
        .expect("check-in id");
    Uuid::parse_str(id).expect("uuid")
}

async fn summary(app: &TestApp, cookie: &str, session_id: &str) -> Value {
    let (status, body) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-sessions/{session_id}"),
        None,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn event_kinds(app: &TestApp, session_id: &str) -> Vec<&'static str> {
    app.state
        .live
        .session_events
        .events_since(Uuid::parse_str(session_id).expect("uuid"), 0)
        .await
        .expect("read the log")
        .iter()
        .map(|event| event.body.kind())
        .collect()
}

/// Waits for the task that ran for `check_in_id` to report, and returns what
/// it decided. A test that held the gate releases it before calling this.
async fn report_for(app: &EnrichmentApp, check_in_id: Uuid) -> EnrichmentOutcome {
    for _ in 0..600 {
        if let Some(report) = app
            .sink
            .lock()
            .expect("sink")
            .iter()
            .find(|report| report.check_in_id == check_in_id)
        {
            return report.outcome.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no enrichment report for {check_in_id} within the bounded wait");
}

async fn connect_ws(addr: SocketAddr, path: &str, cookie: Option<&str>) -> WsStream {
    let url = format!("ws://{addr}{path}");
    let mut request = url.into_client_request().expect("client request");
    if let Some(cookie) = cookie {
        request
            .headers_mut()
            .insert(header::COOKIE, cookie.parse().expect("cookie header"));
    }
    let (stream, _response) = tokio_tungstenite::connect_async(request)
        .await
        .expect("upgrade");
    stream
}

/// The next JSON frame of any type, or `None` on timeout or close.
async fn try_next_frame(ws: &mut WsStream, timeout_ms: u64) -> Option<Value> {
    loop {
        match tokio::time::timeout(Duration::from_millis(timeout_ms), ws.next()).await {
            Err(_) | Ok(None) => return None,
            Ok(Some(Ok(Message::Text(text)))) => {
                return Some(serde_json::from_str(text.as_str()).expect("frame is JSON"));
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) => return None,
            Ok(Some(Ok(_))) => continue,
        }
    }
}

/// Asks for the add form's autofill, whose lookup service is another request's
/// than the enrichment's.
async fn preview(app: &TestApp, cookie: &str, session_id: &str, callsign: &str) -> Value {
    let (status, body) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-sessions/{session_id}/check-in-autofill?callsign={callsign}"),
        None,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body
}

/// Reads frames until the `checkin.enriched` event, returning it and the frame
/// after it.
async fn enriched_frame_and_next(ws: &mut WsStream) -> (Value, Value) {
    loop {
        let frame = try_next_frame(ws, 5_000)
            .await
            .expect("a frame arrives within the window");
        if frame["type"] == "event" && frame["kind"] == "checkin.enriched" {
            let after = try_next_frame(ws, 5_000)
                .await
                .expect("a frame follows the enrichment");
            return (frame, after);
        }
    }
}

// --- The proofs --------------------------------------------------------------

#[tokio::test]
async fn a_lookup_that_answers_after_an_edit_fills_only_what_the_edit_left_empty() {
    let egress = FakeEgress::scripted(vec![login_ok(), qrz_hit()]);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    store_credentials(
        &app.pool,
        account_id_for(&app.pool, "owner@example.com").await,
    )
    .await;

    egress.hold();
    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    let (status, _) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-sessions/{session_id}/check-ins/{check_in_id}"),
        Some(json!({ "callsign": "AA7BQ", "name": "Typed Name", "expectedVersion": 1 })),
        Some(&owner),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the edit lands while the lookup waits"
    );
    egress.release();

    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let entry = roster_entry(&summary(&app, &owner, &session_id).await, "AA7BQ").clone();
    assert_eq!(entry["name"], "Typed Name", "the edit's name is kept");
    assert_eq!(
        entry["location"], "SCOTTSDALE, AZ",
        "the empty location fills"
    );
    assert_eq!(entry["grid"], "DM32af", "the empty grid fills");
    assert_eq!(entry["version"], 3, "add, edit, enrichment");
    assert_eq!(
        event_kinds(&app, &session_id).await,
        vec![
            "session.started",
            "checkin.added",
            "checkin.updated",
            "checkin.enriched"
        ]
    );
}

#[tokio::test]
async fn an_enrichment_is_stamped_with_the_states_clock_when_the_answer_arrives() {
    let egress = FakeEgress::scripted(vec![hamcall(HAMCALL_HIT)]);
    egress.hold();
    let mut app = test_app(egress.clone()).await;
    let added_at = wall_now_millis();
    let clock = FakeClock::new(added_at);
    app.app.state.runtime.clock = Arc::new(clock.clone());
    let (owner, session_id) = owner_with_live_session(&app).await;
    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;

    let answered_at = added_at + 60_000;
    clock.set(answered_at);
    egress.release();
    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));

    let events = app
        .state
        .live
        .session_events
        .events_since(Uuid::parse_str(&session_id).expect("uuid"), 0)
        .await
        .expect("read the log");
    let enriched = events
        .iter()
        .find(|event| event.body.kind() == "checkin.enriched")
        .expect("the fill was appended");
    assert_eq!(enriched.at, answered_at);
}

#[tokio::test]
async fn an_enrichment_uses_the_answer_the_preview_already_got() {
    let egress = FakeEgress::scripted(vec![hamcall(HAMCALL_HIT)]);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let previewed = preview(&app, &owner, &session_id, "AA7BQ").await;
    assert_eq!(previewed["name"], "FRED LLOYD", "arranged: a callbook hit");

    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;

    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));
    assert_eq!(egress.calls(), 1, "the callbook was asked once");
}

#[tokio::test]
async fn an_enrichment_reuses_the_qrz_session_the_preview_opened() {
    let egress = FakeEgress::scripted(vec![login_ok(), qrz_hit(), qrz_hit()]);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    store_credentials(
        &app.pool,
        account_id_for(&app.pool, "owner@example.com").await,
    )
    .await;
    let previewed = preview(&app, &owner, &session_id, "AA7BQ").await;
    assert_eq!(
        previewed["source"], "qrz",
        "arranged: the callbook answered"
    );

    // Another callsign, so the result cache cannot answer for the session.
    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "K1ABC" })).await;

    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));
    assert_eq!(egress.calls(), 3, "one login and two lookups");
}

#[tokio::test]
async fn a_preview_spends_the_lookup_budget_every_request_shares() {
    let egress = FakeEgress::always(200, HAMCALL_HIT);
    let app = test_app_with(
        Some(egress.clone()),
        Some(LookupRateLimiter::with_burst_for_tests(1)),
    )
    .await;
    let (owner, session_id) = owner_with_live_session(&app).await;

    let first = preview(&app, &owner, &session_id, "AA7BQ").await;
    assert_eq!(first["name"], "FRED LLOYD", "arranged: the budget is spent");
    let second = preview(&app, &owner, &session_id, "K1ABC").await;

    assert_eq!(second["outcome"], "unavailable");
    assert_eq!(egress.calls(), 1, "no provider is asked past the budget");
}

#[tokio::test]
async fn a_save_from_a_version_read_before_the_enrichment_is_refused_and_wipes_nothing() {
    let egress = FakeEgress::scripted(vec![login_ok(), qrz_hit()]);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    store_credentials(
        &app.pool,
        account_id_for(&app.pool, "owner@example.com").await,
    )
    .await;

    egress.hold();
    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    let before = roster_entry(&summary(&app, &owner, &session_id).await, "AA7BQ").clone();
    assert_eq!(before["version"], 1, "the form was seeded before the fill");
    egress.release();
    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let kinds_before = event_kinds(&app, &session_id).await;

    let (status, body) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-sessions/{session_id}/check-ins/{check_in_id}"),
        Some(json!({ "callsign": "AA7BQ", "name": "", "location": "", "grid": "", "expectedVersion": 1 })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["type"], "/errors/stale-version");
    assert_eq!(
        event_kinds(&app, &session_id).await,
        kinds_before,
        "nothing appended"
    );
    let entry = roster_entry(&summary(&app, &owner, &session_id).await, "AA7BQ").clone();
    assert_eq!(entry["name"], "FRED LLOYD");
    assert_eq!(entry["location"], "SCOTTSDALE, AZ");
    assert_eq!(entry["grid"], "DM32af");
    assert_eq!(entry["version"], 2);
}

#[tokio::test]
async fn a_session_closed_before_the_lookup_answered_gets_no_enrichment() {
    let egress = FakeEgress::always(200, HAMCALL_HIT);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    // Control: the same setup enriches when the session is live.
    let control = check_in_with(&app, &owner, &session_id, json!({ "callsign": "K1CTL" })).await;
    assert!(matches!(
        report_for(&app, control).await,
        EnrichmentOutcome::Appended { .. }
    ));

    egress.hold();
    let late = check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/close"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    egress.release();

    assert_eq!(report_for(&app, late).await, EnrichmentOutcome::NotLive);
    let kinds = event_kinds(&app, &session_id).await;
    assert_eq!(
        kinds.iter().filter(|k| **k == "checkin.enriched").count(),
        1,
        "only the control was enriched: {kinds:?}"
    );
}

#[tokio::test]
async fn an_entry_removed_before_the_lookup_answered_gets_no_enrichment() {
    let egress = FakeEgress::always(200, HAMCALL_HIT);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let control = check_in_with(&app, &owner, &session_id, json!({ "callsign": "K1CTL" })).await;
    assert!(matches!(
        report_for(&app, control).await,
        EnrichmentOutcome::Appended { .. }
    ));

    egress.hold();
    let removed = check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    let (status, _) = send_json(
        app.router(),
        "DELETE",
        &format!("/api/net-sessions/{session_id}/check-ins/{removed}"),
        Some(json!({ "expectedVersion": 1 })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    egress.release();

    assert_eq!(report_for(&app, removed).await, EnrichmentOutcome::NoOp);
    let kinds = event_kinds(&app, &session_id).await;
    assert_eq!(
        kinds.iter().filter(|k| **k == "checkin.enriched").count(),
        1,
        "only the control was enriched: {kinds:?}"
    );
}

#[tokio::test]
async fn a_callbook_miss_appends_nothing_and_says_so() {
    // One hit for the control, then a 404 for everything after it.
    let egress = FakeEgress::scripted_then(vec![hamcall(HAMCALL_HIT)], 404, "not found");
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let control = check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    assert!(matches!(
        report_for(&app, control).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let before = event_kinds(&app, &session_id).await.len();

    let miss = check_in_with(&app, &owner, &session_id, json!({ "callsign": "K9NVR" })).await;
    assert_eq!(report_for(&app, miss).await, EnrichmentOutcome::LookupMiss);
    assert_eq!(
        event_kinds(&app, &session_id).await.len(),
        before + 1,
        "only the add"
    );
}

#[tokio::test]
async fn a_callbook_that_cannot_be_asked_appends_nothing_and_says_so() {
    // One hit for the control; the exhausted queue then errors every send.
    let egress = FakeEgress::scripted(vec![hamcall(HAMCALL_HIT)]);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let control = check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    assert!(matches!(
        report_for(&app, control).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let before = event_kinds(&app, &session_id).await.len();

    let down = check_in_with(&app, &owner, &session_id, json!({ "callsign": "K9DOWN" })).await;
    assert_eq!(
        report_for(&app, down).await,
        EnrichmentOutcome::LookupUnavailable
    );
    assert_eq!(
        event_kinds(&app, &session_id).await.len(),
        before + 1,
        "only the add"
    );
}

#[tokio::test]
async fn an_exhausted_lookup_budget_asks_no_provider_and_appends_nothing() {
    // A burst of one: the control spends it, the next add finds it gone.
    let egress = FakeEgress::always(200, HAMCALL_HIT);
    let app = test_app_with(
        Some(egress.clone()),
        Some(LookupRateLimiter::with_burst_for_tests(1)),
    )
    .await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let control = check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    assert!(matches!(
        report_for(&app, control).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let calls = egress.calls();
    assert!(calls > 0, "the control asked the callbook");
    let before = event_kinds(&app, &session_id).await.len();

    let limited = check_in_with(&app, &owner, &session_id, json!({ "callsign": "K9LMT" })).await;
    assert_eq!(
        report_for(&app, limited).await,
        EnrichmentOutcome::LookupUnavailable
    );
    assert_eq!(egress.calls(), calls, "no provider was asked");
    assert_eq!(
        event_kinds(&app, &session_id).await.len(),
        before + 1,
        "only the add"
    );
}

#[tokio::test]
async fn an_add_that_carries_every_field_asks_no_source() {
    let egress = FakeEgress::always(200, HAMCALL_HIT);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let control = check_in_with(&app, &owner, &session_id, json!({ "callsign": "K1CTL" })).await;
    assert!(matches!(
        report_for(&app, control).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let calls = egress.calls();
    assert!(calls > 0, "the control asked the callbook");

    let full = check_in_with(
        &app,
        &owner,
        &session_id,
        json!({ "callsign": "AA7BQ", "name": "Ada", "location": "Boston", "grid": "FN42" }),
    )
    .await;
    assert_eq!(
        report_for(&app, full).await,
        EnrichmentOutcome::NothingToFill
    );
    assert_eq!(egress.calls(), calls, "no provider call for a full add");
}

#[tokio::test]
async fn an_add_that_carries_only_a_grid_still_gets_the_other_fields() {
    let app = test_app(FakeEgress::always(200, HAMCALL_HIT)).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let check_in_id = check_in_with(
        &app,
        &owner,
        &session_id,
        json!({ "callsign": "AA7BQ", "grid": "FN42" }),
    )
    .await;
    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));

    let summary = summary(&app, &owner, &session_id).await;
    let entry = roster_entry(&summary, "AA7BQ");
    assert_eq!(entry["name"], "FRED LLOYD");
    assert_eq!(entry["location"], "SCOTTSDALE, AZ");
    assert_eq!(entry["grid"], "FN42", "the add's own grid stays");
}

#[tokio::test]
async fn an_instance_with_no_outbound_client_installed_asks_nothing_and_appends_nothing() {
    // `AppState::new` starts fail-closed; a harness that installs no fake
    // reaches no callbook, so every other suite's adds stay deterministic.
    let app = test_app_with(None, None).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    assert_eq!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::LookupUnavailable
    );
    assert_eq!(
        event_kinds(&app, &session_id).await,
        vec!["session.started", "checkin.added"]
    );
}

#[tokio::test]
async fn the_owner_socket_gets_the_fills_and_a_next_frame_and_the_public_socket_gets_the_id_only() {
    let egress = FakeEgress::scripted(vec![login_ok(), qrz_hit()]);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    store_credentials(
        &app.pool,
        account_id_for(&app.pool, "owner@example.com").await,
    )
    .await;
    let addr = app.spawn_server().await;
    let mut owner_ws = connect_ws(
        addr,
        &format!("/api/net-sessions/{session_id}/ws"),
        Some(&owner),
    )
    .await;
    let mut public_ws = connect_ws(
        addr,
        &format!("/api/net-sessions/{session_id}/live/ws"),
        None,
    )
    .await;
    assert_eq!(
        try_next_frame(&mut owner_ws, 5_000)
            .await
            .expect("snapshot")["type"],
        "snapshot"
    );
    assert_eq!(
        try_next_frame(&mut public_ws, 5_000)
            .await
            .expect("snapshot")["type"],
        "snapshot"
    );

    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    let seq = match report_for(&app, check_in_id).await {
        EnrichmentOutcome::Appended { seq } => seq,
        other => panic!("expected Appended, got {other:?}"),
    };

    let (frame, after) = enriched_frame_and_next(&mut owner_ws).await;
    assert_eq!(frame["seq"], seq);
    assert!(frame.get("actorId").is_none(), "server-minted: {frame}");
    assert_eq!(frame["payload"]["checkInId"], check_in_id.to_string());
    assert_eq!(frame["payload"]["name"], "FRED LLOYD");
    assert_eq!(frame["payload"]["location"], "SCOTTSDALE, AZ");
    assert_eq!(frame["payload"]["grid"], "DM32af");
    assert_eq!(frame["payload"]["source"], "qrz");
    assert_eq!(
        after["type"], "next",
        "one next delta follows the commit: {after}"
    );
    assert_eq!(after["seq"], seq);

    let (frame, after) = enriched_frame_and_next(&mut public_ws).await;
    assert_eq!(frame["seq"], seq);
    let keys: Vec<&str> = frame["payload"]
        .as_object()
        .expect("payload")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, vec!["checkInId"], "the public projection: {frame}");
    assert_eq!(after["type"], "next");
}

#[tokio::test]
async fn a_self_check_in_is_enriched_through_hamcall_and_keeps_the_profile_name() {
    let egress = FakeEgress::always(200, HAMCALL_HIT);
    let app = test_app(egress.clone()).await;
    let (_owner, session_id) = owner_with_live_session(&app).await;
    let participant = sign_in_consent_callsign(&app, "fred@example.com", "aa7bq").await;
    set_profile(&app, &participant, json!({ "displayName": "Profile Fred" })).await;

    let check_in_id = check_in_with(
        &app,
        &participant,
        &session_id,
        json!({ "callsign": "AA7BQ" }),
    )
    .await;
    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let events = app
        .state
        .live
        .session_events
        .events_since(Uuid::parse_str(&session_id).expect("uuid"), 0)
        .await
        .expect("log");
    let enriched = events
        .iter()
        .find(|e| e.body.kind() == "checkin.enriched")
        .expect("the enrichment is in the log");
    assert_eq!(enriched.actor_id, None);
    let payload = netroll_adapters::pg::session_events::to_payload(&enriched.body);
    assert_eq!(payload["source"], "hamcall");
    assert!(
        payload.get("name").is_none(),
        "the profile name was not offered: {payload}"
    );
    assert_eq!(payload["location"], "SCOTTSDALE, AZ");

    let (status, public) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-sessions/{session_id}/live"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(roster_entry(&public, "AA7BQ")["version"], 2);
    let folded = netroll_domain::fold::replay(&events, 0);
    let entry = folded
        .roster
        .iter()
        .find(|e| e.callsign.as_str() == "AA7BQ")
        .expect("on the roster");
    assert_eq!(
        entry.name.as_ref().map(|n| n.as_str()),
        Some("Profile Fred")
    );
    assert_eq!(
        entry.location.as_ref().map(|l| l.as_str()),
        Some("SCOTTSDALE, AZ")
    );
}

// --- The uncommon paths -------------------------------------------------------

#[tokio::test]
async fn a_soft_deleted_owner_profile_is_ignored_and_the_callbook_fills() {
    let egress = FakeEgress::always(200, HAMCALL_HIT);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let fred = sign_in_consent_callsign(&app, "fred@example.com", "aa7bq").await;
    set_profile(
        &app,
        &fred,
        json!({ "displayName": "Profile Fred", "location": "Profile City" }),
    )
    .await;
    let request = Request::builder()
        .method("DELETE")
        .uri("/api/accounts/me")
        .header(header::COOKIE, &fred)
        .body(Body::empty())
        .expect("build request");
    let response = app.router().oneshot(request).await.expect("route");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let entry = roster_entry(&summary(&app, &owner, &session_id).await, "AA7BQ").clone();
    assert_eq!(entry["name"], "FRED LLOYD");
    assert_eq!(entry["location"], "SCOTTSDALE, AZ");
}

#[tokio::test]
async fn a_profile_grid_and_a_callbook_name_both_fill_and_the_source_is_the_callbooks() {
    let egress = FakeEgress::always(200, HAMCALL_NAME_ONLY);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    let ada = sign_in_consent_callsign(&app, "ada@example.com", "k1abc").await;
    set_profile(&app, &ada, json!({ "grid": "FN31pr" })).await;

    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "K1ABC" })).await;
    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let events = app
        .state
        .live
        .session_events
        .events_since(Uuid::parse_str(&session_id).expect("uuid"), 0)
        .await
        .expect("log");
    let enriched = events
        .iter()
        .find(|e| e.body.kind() == "checkin.enriched")
        .expect("in the log");
    let payload = netroll_adapters::pg::session_events::to_payload(&enriched.body);
    assert_eq!(payload["name"], "ADA LOVELACE");
    assert_eq!(payload["grid"], "FN31pr");
    assert!(payload.get("location").is_none(), "{payload}");
    assert_eq!(payload["source"], "hamcall");
}

#[tokio::test]
async fn an_overlong_name_and_a_bad_grid_are_dropped_and_the_valid_location_fills() {
    let egress = FakeEgress::scripted(vec![login_ok(), qrz_hit_with_overlong_name_and_bad_grid()]);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    store_credentials(
        &app.pool,
        account_id_for(&app.pool, "owner@example.com").await,
    )
    .await;

    let check_in_id =
        check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let entry = roster_entry(&summary(&app, &owner, &session_id).await, "AA7BQ").clone();
    assert!(
        entry.get("name").is_none(),
        "the overlong name was dropped: {entry}"
    );
    assert!(
        entry.get("grid").is_none(),
        "the bad grid was dropped: {entry}"
    );
    assert_eq!(entry["location"], "SCOTTSDALE, AZ");
    let events = app
        .state
        .live
        .session_events
        .events_since(Uuid::parse_str(&session_id).expect("uuid"), 0)
        .await
        .expect("log");
    let enriched = events
        .iter()
        .find(|e| e.body.kind() == "checkin.enriched")
        .expect("in the log");
    assert_eq!(
        netroll_adapters::pg::session_events::to_payload(&enriched.body)["source"],
        "qrz"
    );
}

#[tokio::test]
async fn two_adds_racing_each_land_their_own_fill() {
    let egress = FakeEgress::always(200, HAMCALL_HIT);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    egress.hold();
    let first = check_in_with(&app, &owner, &session_id, json!({ "callsign": "K1AAA" })).await;
    let second = check_in_with(&app, &owner, &session_id, json!({ "callsign": "K2BBB" })).await;
    egress.release();
    assert!(matches!(
        report_for(&app, first).await,
        EnrichmentOutcome::Appended { .. }
    ));
    assert!(matches!(
        report_for(&app, second).await,
        EnrichmentOutcome::Appended { .. }
    ));

    let body = summary(&app, &owner, &session_id).await;
    for callsign in ["K1AAA", "K2BBB"] {
        let entry = roster_entry(&body, callsign);
        assert_eq!(entry["location"], "SCOTTSDALE, AZ", "{callsign}");
        assert_eq!(entry["version"], 2, "{callsign}");
    }
    assert_eq!(
        event_kinds(&app, &session_id)
            .await
            .iter()
            .filter(|k| **k == "checkin.enriched")
            .count(),
        2
    );
}

#[tokio::test]
async fn an_answer_for_an_entry_removed_and_re_added_fills_only_the_new_id() {
    let egress = FakeEgress::always(200, HAMCALL_HIT);
    let app = test_app(egress.clone()).await;
    let (owner, session_id) = owner_with_live_session(&app).await;
    egress.hold();
    let old = check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    let (status, _) = send_json(
        app.router(),
        "DELETE",
        &format!("/api/net-sessions/{session_id}/check-ins/{old}"),
        Some(json!({ "expectedVersion": 1 })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let new = check_in_with(&app, &owner, &session_id, json!({ "callsign": "AA7BQ" })).await;
    assert_ne!(old, new);
    egress.release();

    assert_eq!(report_for(&app, old).await, EnrichmentOutcome::NoOp);
    assert!(matches!(
        report_for(&app, new).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let entry = roster_entry(&summary(&app, &owner, &session_id).await, "AA7BQ").clone();
    assert_eq!(entry["checkInId"], new.to_string());
    assert_eq!(entry["version"], 2);
}

#[tokio::test]
async fn the_fill_is_remembered_for_the_nets_next_check_in_of_that_callsign() {
    // One hit, then a miss: the second session's preview answers from memory.
    // The hit sits in the day-long positive cache, which is read before any
    // provider, so the preview runs over a cold cache or the miss is never asked.
    let egress = FakeEgress::scripted_then(vec![hamcall(HAMCALL_HIT)], 404, "not found");
    let app = test_app(egress.clone()).await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session1 = start_session(&app, &owner, &definition_id).await;
    let check_in_id = check_in_with(&app, &owner, &session1, json!({ "callsign": "AA7BQ" })).await;
    assert!(matches!(
        report_for(&app, check_in_id).await,
        EnrichmentOutcome::Appended { .. }
    ));
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session1}/close"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let session2 = start_session(&app, &owner, &definition_id).await;
    let asked_before = egress.calls();
    let mut cold_cache = app.state.clone();
    cold_cache.lookup.lookup_cache = Arc::new(LookupCache::new(cold_cache.runtime.clock.clone()));
    let (status, body) = send_json(
        api_router(cold_cache),
        "GET",
        &format!("/api/net-sessions/{session2}/check-in-autofill?callsign=AA7BQ"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        egress.calls(),
        asked_before + 1,
        "the callbook was asked again and missed"
    );
    assert_eq!(body["name"], "FRED LLOYD");
    assert_eq!(body["location"], "SCOTTSDALE, AZ");
    assert_eq!(body["source"], "roster-memory");
}
