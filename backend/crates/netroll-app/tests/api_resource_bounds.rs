// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The server's own resource bounds, each driven to refusal against a real
//! bound server: the pool's acquire wait, the request deadline, panic
//! containment, the inbound WebSocket frame cap and the live-socket cap.

mod support;

use netroll_adapters::pg::session_events::SessionEventLog;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use netroll_app::config::pool_options;
use netroll_app::http::api_router;
use netroll_app::state::AppState;
use netroll_app::ws::MAX_INBOUND_WS_BYTES;
use netroll_domain::event::SessionEventBody;
use netroll_domain::ports::{
    AvatarStore, AvatarStoreError, BoxFuture, MailError, Mailer, NetSummaryMail,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::accounts::{account_id, sign_in_consent_callsign};
use support::app::{TestApp, test_app_configured};
use support::clock::wall_now_millis;
use support::http::send_json;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
use uuid::Uuid;

type WsStream = tokio_tungstenite::WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Every bounded wait in this file: a hang fails the test instead of the suite.
const WAIT: Duration = Duration::from_secs(5);

/// The request deadline the timeout tests pin, far below `WAIT` and the lock
/// hold, so a request that only answers when the lock is released is red.
const TEST_REQUEST_TIMEOUT: Duration = Duration::from_millis(300);

// --- Fakes -----------------------------------------------------------------

/// A payload no response body may ever echo: the panic test's marker.
const PANIC_PAYLOAD: &str = "avatar-store-panic-payload-6c1e";

/// Panics on every write: the handler bug the panic guard contains.
struct PanickingAvatarStore;

impl AvatarStore for PanickingAvatarStore {
    fn put<'a>(
        &'a self,
        _file_name: &'a str,
        _bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<(), AvatarStoreError>> {
        Box::pin(async { panic!("{PANIC_PAYLOAD}") })
    }
    fn delete<'a>(&'a self, _file_name: &'a str) -> BoxFuture<'a, Result<(), AvatarStoreError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Accepts summaries, which the shared mailer refuses, and hands every other
/// mail to it so the shared sign-in still finds its link.
struct SummaryMailer {
    sign_in_mail: Arc<dyn Mailer + Send + Sync>,
}

impl Mailer for SummaryMailer {
    fn send_magic_link<'a>(
        &'a self,
        to: &'a str,
        link: &'a str,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        self.sign_in_mail.send_magic_link(to, link)
    }
    fn send_email_change<'a>(
        &'a self,
        to: &'a str,
        link: &'a str,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        self.sign_in_mail.send_email_change(to, link)
    }
    fn send_email_change_notice<'a>(
        &'a self,
        to: &'a str,
        new_email: &'a str,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        self.sign_in_mail.send_email_change_notice(to, new_email)
    }
    fn send_net_summary<'a>(
        &'a self,
        _to: &'a str,
        _summary: &'a NetSummaryMail,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        Box::pin(async { Ok(()) })
    }
}

fn accepting_summaries(mut state: AppState) -> AppState {
    state.delivery.mailer = Arc::new(SummaryMailer {
        sign_in_mail: state.delivery.mailer.clone(),
    });
    state
}

// --- Harness ---------------------------------------------------------------

impl TestApp {
    /// Binds a real server on this app's state. No `ConnectInfo`, so every
    /// socket shares the cap's one `unknown` key whatever it forwards, while the
    /// rate limiters read `X-Forwarded-For` (`TRUSTED_PROXIES` is unset here).
    async fn serve(&self) -> SocketAddr {
        serve_state(self.state.clone()).await
    }

    /// Binds a real server the way production serves: every request carries
    /// its TCP peer, so a client bound to another loopback address is another
    /// peer.
    async fn serve_with_peers(&self) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let router = self.router();
        tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .expect("serve");
        });
        addr
    }
}

/// Binds a real server on `state`, with no `ConnectInfo`. A clone of an app's
/// state shares its pool and hub, so a second server can differ in one seam.
async fn serve_state(state: AppState) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let router = api_router(state);
    tokio::spawn(async move {
        axum::serve(listener, router.into_make_service())
            .await
            .expect("serve");
    });
    addr
}

/// A second server on `app`'s state, under the test deadline. The app keeps
/// production's, so a slow sign-in cannot time out while a test sets up.
async fn serve_bounded(app: &TestApp) -> SocketAddr {
    serve_state(
        app.state
            .clone()
            .with_request_timeout_for_tests(TEST_REQUEST_TIMEOUT),
    )
    .await
}

/// One owner (W1AW) and one live session. Returns the owner's cookie and the
/// session id.
async fn owner_and_live_session(app: &TestApp) -> (String, Uuid) {
    let owner = sign_in_consent_callsign(app, "owner@example.com", "w1aw").await;
    let (status, body) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(json!({
            "title": "Sunday Traffic Net",
            "connections": [
                { "kind": "hf", "plannedFrequencyHz": 14_230_000, "band": "20m", "mode": "ssb" }
            ],
            "netCategory": "traffic",
            "netType": "open"
        })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let definition_id = body["id"].as_str().expect("definition id").to_owned();
    let (status, body) = send_json(
        app.router(),
        "POST",
        "/api/net-sessions",
        Some(json!({ "definitionId": definition_id })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let session_id = Uuid::parse_str(body["id"].as_str().expect("session id")).expect("uuid");
    (owner, session_id)
}

/// A transaction holding the session row, so a check-in write blocks inside
/// its own transaction until this one ends.
async fn hold_session_row(
    pool: &PgPool,
    session_id: Uuid,
) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SELECT id FROM net_sessions WHERE id = $1 FOR UPDATE")
        .bind(session_id)
        .execute(&mut *tx)
        .await
        .expect("lock the session row");
    tx
}

/// A check-in POST over real HTTP, on its own task so it can be in flight.
fn post_check_in(
    addr: SocketAddr,
    session_id: Uuid,
    cookie: &str,
    callsign: &str,
) -> JoinHandle<Result<reqwest::Response, reqwest::Error>> {
    let url = format!("http://{addr}/api/net-sessions/{session_id}/check-ins");
    let cookie = cookie.to_owned();
    let body = json!({ "callsign": callsign }).to_string();
    tokio::spawn(async move {
        reqwest::Client::new()
            .post(url)
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
    })
}

async fn check_ins_added(pool: &PgPool, session_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM session_events WHERE session_id = $1 AND kind = 'checkin.added'",
    )
    .bind(session_id)
    .fetch_one(pool)
    .await
    .expect("count check-ins")
}

/// Appends an event straight through the log and publishes it, as a writer
/// does post-commit. Returns its seq.
async fn append_and_publish(app: &TestApp, session_id: Uuid) -> u64 {
    let body = SessionEventBody::FrequencyChanged {
        connection_id: Uuid::from_u128(0x23_05),
        operating_frequency_hz: 7_200_000,
    };
    let event = SessionEventLog::new(app.pool.clone())
        .append(session_id, &body, None, wall_now_millis())
        .await
        .expect("append event");
    app.state.live.hub.publish(session_id, &event);
    event.seq
}

fn owner_path(session_id: Uuid) -> String {
    format!("/api/net-sessions/{session_id}/ws")
}

fn public_path(session_id: Uuid) -> String {
    format!("/api/net-sessions/{session_id}/live/ws")
}

/// Attempts an upgrade, with the cookie, `Origin` and forwarded client
/// address each optional, returning the handshake's own outcome.
async fn upgrade(
    addr: SocketAddr,
    path: &str,
    cookie: Option<&str>,
    origin: Option<&str>,
    client: Option<&str>,
) -> Result<WsStream, WsError> {
    let mut request = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("client request");
    let headers = request.headers_mut();
    if let Some(cookie) = cookie {
        headers.insert(header::COOKIE, cookie.parse().expect("cookie header"));
    }
    if let Some(origin) = origin {
        headers.insert(header::ORIGIN, origin.parse().expect("origin header"));
    }
    if let Some(client) = client {
        headers.insert("x-forwarded-for", client.parse().expect("forwarded header"));
    }
    let attempt = tokio::time::timeout(WAIT, tokio_tungstenite::connect_async(request)).await;
    assert!(attempt.is_ok(), "the handshake answers within {WAIT:?}");
    attempt.unwrap().map(|(stream, _response)| stream)
}

/// Attempts an upgrade from the loopback address `source`, so the server sees
/// that address as the TCP peer, optionally forwarding `forwarded` as the
/// client.
async fn upgrade_from(
    source: &str,
    addr: SocketAddr,
    path: &str,
    forwarded: Option<&str>,
) -> Result<WsStream, WsError> {
    upgrade_from_as(source, addr, path, forwarded, None).await
}

/// As [`upgrade_from`], optionally carrying a session cookie for the owner
/// route.
async fn upgrade_from_as(
    source: &str,
    addr: SocketAddr,
    path: &str,
    forwarded: Option<&str>,
    cookie: Option<&str>,
) -> Result<WsStream, WsError> {
    let socket = tokio::net::TcpSocket::new_v4().expect("client socket");
    socket
        .bind(format!("{source}:0").parse().expect("source address"))
        .expect("bind the client's source address");
    let stream = socket.connect(addr).await.expect("connect");
    let mut request = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("client request");
    if let Some(forwarded) = forwarded {
        request.headers_mut().insert(
            "x-forwarded-for",
            forwarded.parse().expect("forwarded header"),
        );
    }
    if let Some(cookie) = cookie {
        request
            .headers_mut()
            .insert(header::COOKIE, cookie.parse().expect("cookie header"));
    }
    let attempt = tokio::time::timeout(
        WAIT,
        tokio_tungstenite::client_async(request, MaybeTlsStream::Plain(stream)),
    )
    .await;
    assert!(attempt.is_ok(), "the handshake answers within {WAIT:?}");
    attempt.unwrap().map(|(stream, _response)| stream)
}

/// The parts of a refused handshake a client can read.
#[derive(Debug)]
struct Refusal {
    status: u16,
    content_type: Option<String>,
    retry_after: Option<String>,
    problem_type: Option<String>,
}

/// The refusal an upgrade answered with; `None` when it opened a socket (or
/// failed some other way).
fn refusal(outcome: Result<WsStream, WsError>) -> Option<Refusal> {
    match outcome {
        Err(WsError::Http(response)) => {
            let header_text = |name: &str| {
                response
                    .headers()
                    .get(name)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned)
            };
            let problem_type = response
                .body()
                .as_deref()
                .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
                .and_then(|body| body["type"].as_str().map(str::to_owned));
            Some(Refusal {
                status: response.status().as_u16(),
                content_type: header_text("content-type"),
                retry_after: header_text("retry-after"),
                problem_type,
            })
        }
        _ => None,
    }
}

/// Asserts `outcome` is the socket-limit refusal: 503 problem+json,
/// `/errors/socket-limit`, `Retry-After: 5`.
fn assert_socket_limit(outcome: Result<WsStream, WsError>, what: &str) {
    let refused = refusal(outcome);
    assert!(
        refused.is_some(),
        "{what}: the upgrade is refused, no socket opens"
    );
    let refused = refused.unwrap();
    assert_eq!(refused.status, 503, "{what}: {refused:?}");
    assert_eq!(
        refused.problem_type.as_deref(),
        Some("/errors/socket-limit"),
        "{what}: {refused:?}"
    );
    assert_eq!(
        refused.content_type.as_deref(),
        Some("application/problem+json"),
        "{what}: {refused:?}"
    );
    assert_eq!(
        refused.retry_after.as_deref(),
        Some("5"),
        "{what}: {refused:?}"
    );
}

/// The next JSON text frame other than a `next` frame, skipping Ping/Pong;
/// `None` on timeout or on the socket ending.
async fn next_data_frame(ws: &mut WsStream, timeout: Duration) -> Option<Value> {
    loop {
        match tokio::time::timeout(timeout, ws.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let frame: Value = serde_json::from_str(text.as_str()).expect("frame is JSON");
                if frame["type"] != "next" {
                    return Some(frame);
                }
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            Ok(Some(Ok(_))) => continue,
            Err(_) | Ok(None) | Ok(Some(Err(_))) => return None,
        }
    }
}

/// Whether the socket ends (a close frame, end of stream or a transport error)
/// within `window`, reading past any data frames.
async fn socket_ends_within(ws: &mut WsStream, window: Duration) -> bool {
    let deadline = Instant::now() + window;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Err(_) => return false,
            Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_)))) => return true,
            Ok(Some(Ok(_))) => continue,
        }
    }
}

/// Opens `path` and reads its first frame, so the socket is past its snapshot
/// and in its live loop.
async fn live_socket(addr: SocketAddr, path: &str, cookie: Option<&str>) -> WsStream {
    let mut ws = upgrade(addr, path, cookie, None, None)
        .await
        .expect("the socket upgrades");
    assert!(
        next_data_frame(&mut ws, WAIT).await.is_some(),
        "the snapshot arrives"
    );
    ws
}

/// Whether the socket still delivers a freshly published event, reading past
/// any earlier event it had queued.
async fn still_delivers(app: &TestApp, ws: &mut WsStream, session_id: Uuid) -> bool {
    let seq = append_and_publish(app, session_id).await;
    loop {
        match next_data_frame(ws, WAIT)
            .await
            .and_then(|frame| frame["seq"].as_u64())
        {
            Some(seen) if seen == seq => return true,
            Some(seen) if seen < seq => continue,
            _ => return false,
        }
    }
}

/// Polls `check` until it holds or `WAIT` elapses.
async fn eventually<F, Fut>(check: F) -> bool
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if check().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

// --- The pool --------------------------------------------------------------

#[tokio::test]
async fn a_pool_with_its_one_connection_held_refuses_a_second_acquire_at_its_timeout() {
    let database = support::postgres::migrated_database().await;
    let acquire_timeout = Duration::from_millis(300);
    let pool = pool_options(1, acquire_timeout)
        .connect_with(database.connect_options())
        .await
        .expect("connect");
    let _held = pool.acquire().await.expect("the one connection");

    let started = Instant::now();
    let second = tokio::time::timeout(WAIT, pool.acquire()).await;
    let elapsed = started.elapsed();

    assert!(second.is_ok(), "the second acquire answers within {WAIT:?}");
    assert!(
        matches!(second.unwrap(), Err(sqlx::Error::PoolTimedOut)),
        "a full one-connection pool refuses the second acquire"
    );
    assert!(
        elapsed >= acquire_timeout && elapsed < Duration::from_secs(2),
        "the refusal comes at the acquire timeout, not before and not long after: {elapsed:?}"
    );
}

// --- The request deadline ----------------------------------------------------

#[tokio::test]
async fn a_request_stalled_past_the_bound_answers_503_and_its_write_never_lands() {
    let app = test_app_configured(|state| state).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let addr = serve_bounded(&app).await;
    let hold = hold_session_row(&app.pool, session_id).await;

    let started = Instant::now();
    let answered =
        tokio::time::timeout(WAIT, post_check_in(addr, session_id, &owner, "K1ABC")).await;
    let elapsed = started.elapsed();

    assert!(
        answered.is_ok(),
        "the request answers while the session row is still locked"
    );
    let response = answered
        .unwrap()
        .expect("the request task did not panic")
        .expect("the server answers");
    assert_eq!(response.status().as_u16(), 503);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
    assert!(
        response.headers().get("retry-after").is_none(),
        "no Retry-After: the write may have landed"
    );
    let body: Value =
        serde_json::from_str(&response.text().await.expect("body")).expect("problem body");
    assert_eq!(body["type"], "/errors/request-timeout");
    assert!(
        elapsed >= TEST_REQUEST_TIMEOUT && elapsed < Duration::from_secs(2),
        "the answer comes at the bound: {elapsed:?}"
    );

    // The handler was dropped inside its transaction, so releasing the row
    // lets that transaction end without committing.
    hold.rollback().await.expect("release the session row");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        check_ins_added(&app.pool, session_id).await,
        0,
        "the timed-out handler's write never commits"
    );
}

#[tokio::test]
async fn an_upgraded_socket_outlives_the_request_bound() {
    let app = test_app_configured(|state| state).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let addr = serve_bounded(&app).await;
    let mut public = live_socket(addr, &public_path(session_id), None).await;
    let mut owned = live_socket(addr, &owner_path(session_id), Some(&owner)).await;

    tokio::time::sleep(TEST_REQUEST_TIMEOUT * 3).await;

    let seq = append_and_publish(&app, session_id).await;
    for (name, ws) in [("public", &mut public), ("owner", &mut owned)] {
        let frame = next_data_frame(ws, WAIT).await;
        assert!(
            frame.as_ref().is_some_and(|frame| frame["seq"] == seq),
            "the {name} socket still streams past the request bound: {frame:?}"
        );
    }
}

#[tokio::test]
async fn a_health_probe_stalled_past_the_bound_answers_the_request_timeout() {
    let app =
        test_app_configured(|state| state.with_request_timeout_for_tests(TEST_REQUEST_TIMEOUT))
            .await;
    let addr = app.serve().await;
    // Every pooled connection held, so the probe's ping waits on the pool for
    // its own two seconds unless the request bound answers first.
    let mut held = Vec::new();
    for _ in 0..app.pool.options().get_max_connections() {
        held.push(app.pool.acquire().await.expect("hold a connection"));
    }

    let started = Instant::now();
    let answered = tokio::time::timeout(WAIT, reqwest::get(format!("http://{addr}/healthz"))).await;
    let elapsed = started.elapsed();

    assert!(answered.is_ok(), "the probe answers within {WAIT:?}");
    let response = answered.unwrap().expect("the server answers");
    assert_eq!(response.status().as_u16(), 503);
    let body: Value =
        serde_json::from_str(&response.text().await.expect("body")).expect("JSON body");
    assert_eq!(
        body["type"], "/errors/request-timeout",
        "the probe is answered by the request bound, not by its own ping timeout: {body}"
    );
    assert!(
        elapsed >= TEST_REQUEST_TIMEOUT && elapsed < Duration::from_millis(1500),
        "the answer comes at the bound: {elapsed:?}"
    );
}

// --- The deadline and a write's publish --------------------------------------

/// The deadline of a request whose write must commit before the cut. Far above
/// `TEST_REQUEST_TIMEOUT`: a commit that loses the race rolls back and nothing
/// is ever published, which a loaded machine did to a 300 ms deadline.
const COMMIT_FIRST_TIMEOUT: Duration = Duration::from_secs(2);

/// A wait between a commit and its publish that outlasts that deadline, and
/// ends inside `WAIT` counted from the cut.
const PAST_THE_DEADLINE: Duration = Duration::from_secs(3);

/// How many of the sweep's sites run at once: each one waits out the publish
/// delay, and each holds an app and a database of its own.
const SITES_AT_ONCE: usize = 5;

async fn events_of_kind(pool: &PgPool, session_id: Uuid, kind: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM session_events WHERE session_id = $1 AND kind = $2")
        .bind(session_id)
        .bind(kind)
        .fetch_one(pool)
        .await
        .expect("count events")
}

/// Asserts `answered` is the request-timeout refusal.
async fn assert_request_timeout(
    answered: Result<Result<reqwest::Response, reqwest::Error>, tokio::time::error::Elapsed>,
) {
    assert!(answered.is_ok(), "the request answers within {WAIT:?}");
    let response = answered.unwrap().expect("the server answers");
    assert_eq!(response.status().as_u16(), 503, "arranged: cut off");
    let body: Value =
        serde_json::from_str(&response.text().await.expect("body")).expect("problem body");
    assert_eq!(body["type"], "/errors/request-timeout", "arranged: cut off");
}

/// Posts `body` to `path` with the owner's cookie and expects the deadline to
/// answer it.
async fn post_cut_off_by_the_deadline(addr: SocketAddr, path: &str, cookie: &str, body: Value) {
    let request = reqwest::Client::new()
        .post(format!("http://{addr}{path}"))
        .header("cookie", cookie)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send();
    assert_request_timeout(tokio::time::timeout(WAIT, request).await).await;
}

/// Whether the next event frame on `ws` is one of `kind`.
async fn next_event_is(ws: &mut WsStream, kind: &str) -> bool {
    next_data_frame(ws, WAIT)
        .await
        .is_some_and(|frame| frame["type"] == "event" && frame["kind"] == kind)
}

fn enrichment_sink() -> netroll_app::enrichment::EnrichmentSink {
    Arc::new(Mutex::new(Vec::new()))
}

async fn an_enrichment_ran(sink: &netroll_app::enrichment::EnrichmentSink) -> bool {
    eventually(|| async { !sink.lock().expect("sink").is_empty() }).await
}

#[tokio::test]
async fn a_close_cut_off_between_its_commit_and_its_publish_still_reaches_the_live_socket() {
    let app = test_app_configured(|state| state).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let mut ws = live_socket(app.serve().await, &owner_path(session_id), Some(&owner)).await;
    // The close's audit row commits with it, so the stall sits on the publish:
    // the handler waits out its deadline between the commit and the publish.
    let slow = serve_state(
        app.state
            .clone()
            .with_request_timeout_for_tests(COMMIT_FIRST_TIMEOUT)
            .with_commit_publish_delay_for_tests(PAST_THE_DEADLINE),
    )
    .await;

    post_cut_off_by_the_deadline(
        slow,
        &format!("/api/net-sessions/{session_id}/close"),
        &owner,
        json!({}),
    )
    .await;
    assert_eq!(
        events_of_kind(&app.pool, session_id, "session.closed").await,
        1,
        "arranged: the close committed before the deadline cut the request off"
    );

    assert!(
        next_event_is(&mut ws, "session.closed").await,
        "a committed close is published to the live socket though its request timed out"
    );
}

#[tokio::test]
async fn a_check_in_cut_off_before_its_publish_still_reaches_the_live_socket() {
    let app = test_app_configured(|state| state).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let mut ws = live_socket(app.serve().await, &owner_path(session_id), Some(&owner)).await;
    let slow = serve_state(
        app.state
            .clone()
            .with_request_timeout_for_tests(COMMIT_FIRST_TIMEOUT)
            .with_commit_publish_delay_for_tests(PAST_THE_DEADLINE),
    )
    .await;

    post_cut_off_by_the_deadline(
        slow,
        &format!("/api/net-sessions/{session_id}/check-ins"),
        &owner,
        json!({ "callsign": "K1ABC" }),
    )
    .await;
    assert_eq!(
        check_ins_added(&app.pool, session_id).await,
        1,
        "arranged: the check-in committed before the deadline cut the request off"
    );

    assert!(
        next_event_is(&mut ws, "checkin.added").await,
        "a committed check-in is published to the live socket though its request timed out"
    );
}

#[tokio::test]
async fn a_check_in_cut_off_before_its_publish_is_still_enriched() {
    let sink = enrichment_sink();
    let app = test_app_configured(|state| state.with_enrichment_sink_for_tests(sink.clone())).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let slow = serve_state(
        app.state
            .clone()
            .with_request_timeout_for_tests(COMMIT_FIRST_TIMEOUT)
            .with_commit_publish_delay_for_tests(PAST_THE_DEADLINE),
    )
    .await;

    post_cut_off_by_the_deadline(
        slow,
        &format!("/api/net-sessions/{session_id}/check-ins"),
        &owner,
        json!({ "callsign": "K1ABC" }),
    )
    .await;
    assert_eq!(
        check_ins_added(&app.pool, session_id).await,
        1,
        "arranged: the check-in committed before the deadline cut the request off"
    );

    assert!(
        an_enrichment_ran(&sink).await,
        "the committed check-in's callbook fill still runs though its request timed out"
    );
}

#[tokio::test]
async fn a_close_cut_off_before_its_publish_still_reaches_the_live_socket() {
    let app = test_app_configured(|state| state).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let mut ws = live_socket(app.serve().await, &owner_path(session_id), Some(&owner)).await;
    let slow = serve_state(
        app.state
            .clone()
            .with_request_timeout_for_tests(COMMIT_FIRST_TIMEOUT)
            .with_commit_publish_delay_for_tests(PAST_THE_DEADLINE),
    )
    .await;

    post_cut_off_by_the_deadline(
        slow,
        &format!("/api/net-sessions/{session_id}/close"),
        &owner,
        json!({}),
    )
    .await;
    assert_eq!(
        events_of_kind(&app.pool, session_id, "session.closed").await,
        1,
        "arranged: the close committed before the deadline cut the request off"
    );

    assert!(
        next_event_is(&mut ws, "session.closed").await,
        "a committed close is published to the live socket though its request timed out"
    );
}

#[tokio::test]
async fn a_close_cut_off_between_its_commit_and_its_publish_still_runs_its_delivery() {
    let app = test_app_configured(accepting_summaries).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let definition_id: Uuid =
        sqlx::query_scalar("SELECT definition_id FROM net_sessions WHERE id = $1")
            .bind(session_id)
            .fetch_one(&app.pool)
            .await
            .expect("the session's definition");
    let (status, _) = send_json(
        app.router(),
        "PUT",
        &format!("/api/net-definitions/{definition_id}/delivery-config"),
        Some(json!({ "emails": ["owner@example.com"], "webhookUrl": null })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "arranged: the net mails its owner");
    // The delivery is spawned after the publish, so the stall on the publish
    // holds it past the deadline too.
    let slow = serve_state(
        app.state
            .clone()
            .with_request_timeout_for_tests(COMMIT_FIRST_TIMEOUT)
            .with_commit_publish_delay_for_tests(PAST_THE_DEADLINE),
    )
    .await;

    post_cut_off_by_the_deadline(
        slow,
        &format!("/api/net-sessions/{session_id}/close"),
        &owner,
        json!({}),
    )
    .await;
    assert_eq!(
        events_of_kind(&app.pool, session_id, "session.closed").await,
        1,
        "arranged: the close committed before the deadline cut the request off"
    );

    let pool = app.pool.clone();
    let delivered = eventually(|| async {
        let (planned, pending): (i64, i64) = sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE state = 'pending')
               FROM net_delivery_jobs WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_one(&pool)
        .await
        .expect("count delivery legs");
        planned > 0 && pending == 0
    })
    .await;
    assert!(
        delivered,
        "a committed close's delivery still runs though its request timed out"
    );
}

#[tokio::test]
async fn a_start_cut_off_before_its_publish_is_still_audited() {
    let app = test_app_configured(|state| state).await;
    let (owner, _session_id) = owner_and_live_session(&app).await;
    let (status, body) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(json!({
            "title": "Monday Traffic Net",
            "connections": [
                { "kind": "hf", "plannedFrequencyHz": 7_230_000, "band": "40m", "mode": "ssb" }
            ],
            "netCategory": "traffic",
            "netType": "open"
        })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "arranged: a second net");
    let definition_id = body["id"].as_str().expect("definition id").to_owned();
    let slow = serve_state(
        app.state
            .clone()
            .with_request_timeout_for_tests(COMMIT_FIRST_TIMEOUT)
            .with_commit_publish_delay_for_tests(PAST_THE_DEADLINE),
    )
    .await;
    let pool = app.pool.clone();
    let starts_audited = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_log WHERE action = 'session-started'",
        )
        .fetch_one(&pool)
        .await
        .expect("count start audits")
    };
    assert_eq!(starts_audited().await, 1, "arranged: the first net's start");

    post_cut_off_by_the_deadline(
        slow,
        "/api/net-sessions",
        &owner,
        json!({ "definitionId": definition_id }),
    )
    .await;

    assert!(
        eventually(|| async { starts_audited().await == 2 }).await,
        "a committed start is audited though its request timed out"
    );
}

#[tokio::test]
async fn a_panic_after_the_commit_answers_a_problem_json_500_and_the_server_keeps_serving() {
    let app = test_app_configured(|state| state).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let addr = serve_state(app.state.clone().with_commit_publish_panic_for_tests()).await;

    let response = reqwest::Client::new()
        .post(format!(
            "http://{addr}/api/net-sessions/{session_id}/check-ins"
        ))
        .header("cookie", &owner)
        .header("content-type", "application/json")
        .body(json!({ "callsign": "K1ABC" }).to_string())
        .send()
        .await
        .expect("the server answers");
    assert_eq!(response.status().as_u16(), 500);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
    let body: Value =
        serde_json::from_str(&response.text().await.expect("body")).expect("problem body");
    assert_eq!(body["type"], "/errors/internal");

    let next = reqwest::get(format!("http://{addr}/healthz"))
        .await
        .expect("the server answers again");
    assert_eq!(next.status().as_u16(), 200, "the server keeps serving");
}

// --- Every publish site past its deadline ------------------------------------

/// The fifteen handlers that publish a committed write.
#[derive(Debug, Clone, Copy)]
enum Site {
    StartSession,
    HandOffControl,
    ClaimControl,
    CloseSession,
    ChangeFrequency,
    AddCheckIn,
    EditCheckIn,
    RemoveCheckIn,
    ModerateCheckIn,
    ReorderRoster,
    ArrangeRoster,
    SetWorkedStation,
    ApplyRollCall,
    SetNetNote,
    SetRosterOrderMode,
}

const EVERY_SITE: [Site; 15] = [
    Site::StartSession,
    Site::HandOffControl,
    Site::ClaimControl,
    Site::CloseSession,
    Site::ChangeFrequency,
    Site::AddCheckIn,
    Site::EditCheckIn,
    Site::RemoveCheckIn,
    Site::ModerateCheckIn,
    Site::ReorderRoster,
    Site::ArrangeRoster,
    Site::SetWorkedStation,
    Site::ApplyRollCall,
    Site::SetNetNote,
    Site::SetRosterOrderMode,
];

/// What a cut-off write must still be seen to do once its publish runs.
enum Seen {
    /// An event of this kind reaches the session's live socket.
    Event(&'static str),
    /// A start has no subscriber yet (nobody knows the new session's id), so
    /// nothing observes its publish; its audit row commits with the start, so
    /// this checks only that a cut-off start stays audited.
    StartAudited,
}

/// One arranged write, ready to be sent to a server whose publish outlasts
/// its deadline.
struct CutOffWrite {
    method: reqwest::Method,
    path: String,
    body: Value,
    actor: String,
    observer: String,
    session_id: Uuid,
    seen: Seen,
}

async fn session_summary(app: &TestApp, cookie: &str, session_id: Uuid) -> Value {
    let (status, summary) = send_json(
        app.router(),
        "GET",
        &format!("/api/net-sessions/{session_id}"),
        None,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "arranged: the session summary");
    summary
}

/// Logs `callsign` on the roster and returns the entry's id.
async fn logged(app: &TestApp, cookie: &str, session_id: Uuid, callsign: &str) -> String {
    let (status, summary) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/check-ins"),
        Some(json!({ "callsign": callsign })),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "arranged: {callsign} logged");
    summary["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .find(|entry| entry["callsign"] == callsign)
        .expect("the new entry")["checkInId"]
        .as_str()
        .expect("entry id")
        .to_owned()
}

async fn granted(app: &TestApp, owner: &str, session_id: Uuid, callsign: &str, role: &str) {
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/roles"),
        Some(json!({ "callsign": callsign, "role": role })),
        Some(owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "arranged: {callsign} is {role}");
}

async fn second_definition(app: &TestApp, owner: &str) -> String {
    let (status, body) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(json!({
            "title": "Monday Traffic Net",
            "connections": [
                { "kind": "hf", "plannedFrequencyHz": 7_230_000, "band": "40m", "mode": "ssb" }
            ],
            "netCategory": "traffic",
            "netType": "open"
        })),
        Some(owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "arranged: a second net");
    body["id"].as_str().expect("definition id").to_owned()
}

async fn starts_audited(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'session-started'")
        .fetch_one(pool)
        .await
        .expect("count start audits")
}

/// Arranges one live session so that `site`'s request appends an event.
async fn arranged_write(app: &TestApp, site: Site) -> CutOffWrite {
    use reqwest::Method;
    let (owner, session_id) = owner_and_live_session(app).await;
    let at = |tail: &str| format!("/api/net-sessions/{session_id}{tail}");
    let by_owner = |method: Method, path: String, body: Value, kind: &'static str| CutOffWrite {
        method,
        path,
        body,
        actor: owner.clone(),
        observer: owner.clone(),
        session_id,
        seen: Seen::Event(kind),
    };
    match site {
        Site::StartSession => {
            let definition_id = second_definition(app, &owner).await;
            CutOffWrite {
                seen: Seen::StartAudited,
                ..by_owner(
                    Method::POST,
                    "/api/net-sessions".to_owned(),
                    json!({ "definitionId": definition_id }),
                    "session.started",
                )
            }
        }
        Site::HandOffControl => {
            sign_in_consent_callsign(app, "control@example.com", "n1cck").await;
            granted(app, &owner, session_id, "n1cck", "net-control").await;
            let target = account_id(&app.pool, "n1cck").await;
            by_owner(
                Method::POST,
                at("/handoff"),
                json!({ "targetAccountId": target }),
                "control.handed-off",
            )
        }
        Site::ClaimControl => {
            let logger = sign_in_consent_callsign(app, "logger@example.com", "n1cck").await;
            granted(app, &owner, session_id, "n1cck", "logger").await;
            // No presence was ever beaten, so one monitor tick stalls the net.
            netroll_app::presence_monitor::run_presence_monitor_tick(
                app.state.live.net_sessions.as_ref(),
                &app.state.commit_publisher(),
                &app.state.live.session_presence,
                wall_now_millis(),
                90_000,
                900_000,
                &app.state.delivery_service(),
            )
            .await
            .expect("monitor tick");
            assert_eq!(
                events_of_kind(&app.pool, session_id, "ncs.stalled").await,
                1,
                "arranged: the net is stalled"
            );
            CutOffWrite {
                actor: logger,
                ..by_owner(
                    Method::POST,
                    at("/claim-control"),
                    json!({}),
                    "control.handed-off",
                )
            }
        }
        Site::CloseSession => by_owner(Method::POST, at("/close"), json!({}), "session.closed"),
        Site::ChangeFrequency => {
            let summary = session_summary(app, &owner, session_id).await;
            let connection_id = summary["connections"][0]["id"]
                .as_str()
                .expect("the session's connection id")
                .to_owned();
            by_owner(
                Method::POST,
                at("/frequency"),
                json!({ "connectionId": connection_id, "operatingFrequency": "14.250" }),
                "frequency.changed",
            )
        }
        Site::AddCheckIn => by_owner(
            Method::POST,
            at("/check-ins"),
            json!({ "callsign": "K1ABC" }),
            "checkin.added",
        ),
        Site::EditCheckIn => {
            let id = logged(app, &owner, session_id, "K1ABC").await;
            by_owner(
                Method::PUT,
                at(&format!("/check-ins/{id}")),
                json!({ "callsign": "K1ABC", "precedence": "priority", "expectedVersion": 1 }),
                "checkin.updated",
            )
        }
        Site::RemoveCheckIn => {
            let id = logged(app, &owner, session_id, "K1ABC").await;
            by_owner(
                Method::DELETE,
                at(&format!("/check-ins/{id}")),
                json!({ "expectedVersion": 1 }),
                "checkin.removed",
            )
        }
        Site::ModerateCheckIn => {
            let id = logged(app, &owner, session_id, "K1ABC").await;
            by_owner(
                Method::POST,
                at(&format!("/check-ins/{id}/moderate")),
                json!({ "block": false, "expectedVersion": 1 }),
                "checkin.removed",
            )
        }
        Site::ReorderRoster => {
            logged(app, &owner, session_id, "W1AAA").await;
            let urgent = logged(app, &owner, session_id, "W1BBB").await;
            let (status, _) = send_json(
                app.router(),
                "PUT",
                &at(&format!("/check-ins/{urgent}")),
                Some(json!({
                    "callsign": "W1BBB", "precedence": "emergency", "expectedVersion": 1
                })),
                Some(&owner),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "arranged: the later entry outranks");
            by_owner(
                Method::POST,
                at("/reorder"),
                json!({ "by": "precedence" }),
                // A precedence reorder is recorded as an arrangement.
                "roster.arranged",
            )
        }
        Site::ArrangeRoster => {
            let first = logged(app, &owner, session_id, "W1AAA").await;
            let second = logged(app, &owner, session_id, "W1BBB").await;
            let order_seq = session_summary(app, &owner, session_id).await["orderSeq"]
                .as_u64()
                .expect("orderSeq");
            by_owner(
                Method::PUT,
                at("/roster-order"),
                json!({ "order": [second, first], "expectedOrderSeq": order_seq }),
                "roster.arranged",
            )
        }
        Site::SetWorkedStation => {
            let id = logged(app, &owner, session_id, "K1ABC").await;
            by_owner(
                Method::POST,
                at("/worked-station"),
                json!({ "checkInId": id }),
                "station.worked-set",
            )
        }
        Site::ApplyRollCall => {
            let id = logged(app, &owner, session_id, "K1ABC").await;
            let roll_seq = session_summary(app, &owner, session_id).await["rollSeq"]
                .as_u64()
                .expect("rollSeq");
            by_owner(
                Method::POST,
                at("/advance"),
                json!({ "outcome": "worked", "to": id, "expectedRollSeq": roll_seq }),
                "cursor.moved",
            )
        }
        Site::SetNetNote => by_owner(
            Method::PUT,
            at("/net-note"),
            json!({ "note": "Traffic first" }),
            "session.note-set",
        ),
        Site::SetRosterOrderMode => by_owner(
            Method::POST,
            at("/roster-order-mode"),
            json!({ "mode": "worked-sink" }),
            "roster.order-mode-set",
        ),
    }
}

async fn events_logged(pool: &PgPool, session_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM session_events WHERE session_id = $1")
        .bind(session_id)
        .fetch_one(pool)
        .await
        .expect("count events")
}

/// Whether an event of `kind` reaches `ws`, reading past any other frame.
async fn an_event_arrives(ws: &mut WsStream, kind: &str) -> bool {
    while let Some(frame) = next_data_frame(ws, WAIT).await {
        if frame["type"] == "event" && frame["kind"] == kind {
            return true;
        }
    }
    false
}

/// Sends `write` to a server whose publish outlasts its deadline, and reports
/// what went missing: the 503 that arranges the cut, the commit it must follow,
/// or the publish after it.
async fn seen_after_its_cut_off(app: &TestApp, write: CutOffWrite) -> Result<(), String> {
    let mut ws = live_socket(
        app.serve().await,
        &owner_path(write.session_id),
        Some(&write.observer),
    )
    .await;
    let slow = serve_state(
        app.state
            .clone()
            .with_request_timeout_for_tests(COMMIT_FIRST_TIMEOUT)
            .with_commit_publish_delay_for_tests(PAST_THE_DEADLINE),
    )
    .await;
    let logged_before = events_logged(&app.pool, write.session_id).await;
    let response = tokio::time::timeout(
        WAIT,
        reqwest::Client::new()
            .request(write.method, format!("http://{slow}{}", write.path))
            .header("cookie", &write.actor)
            .header("content-type", "application/json")
            .body(write.body.to_string())
            .send(),
    )
    .await
    .map_err(|_| "the request did not answer".to_owned())?
    .map_err(|error| format!("the request failed: {error}"))?;
    let status = response.status().as_u16();
    if status != 503 {
        let body = response.text().await.unwrap_or_default();
        return Err(format!("arranged request was not cut off: {status} {body}"));
    }
    match write.seen {
        Seen::Event(kind) => {
            if an_event_arrives(&mut ws, kind).await {
                return Ok(());
            }
            // A write that lost the race to the deadline rolled back: that is
            // the arrangement failing, not a publish going missing.
            if events_logged(&app.pool, write.session_id).await == logged_before {
                return Err(format!(
                    "arranged write was cut off before it committed: no {kind} event to publish"
                ));
            }
            Err(format!("no {kind} event reached the live socket"))
        }
        Seen::StartAudited => {
            let pool = app.pool.clone();
            eventually(|| async { starts_audited(&pool).await == 2 })
                .await
                .then_some(())
                .ok_or_else(|| "the start was never audited".to_owned())
        }
    }
}

// Worker threads, so the sites arranging themselves on the test's own thread
// do not hold up the servers answering the other sites against their deadline.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_write_cut_off_before_its_publish_is_still_seen_by_the_live_socket() {
    // `buffered`, not `buffer_unordered`: the answers keep the sites' order.
    let answers: Vec<Option<String>> = futures_util::stream::iter(EVERY_SITE)
        .map(|site| async move {
            let app = test_app_configured(|state| state).await;
            let write = arranged_write(&app, site).await;
            seen_after_its_cut_off(&app, write)
                .await
                .err()
                .map(|why| format!("{site:?}: {why}"))
        })
        .buffered(SITES_AT_ONCE)
        .collect()
        .await;
    assert_eq!(answers.len(), EVERY_SITE.len(), "every site was walked");
    let missing: Vec<String> = answers.into_iter().flatten().collect();

    assert!(
        missing.is_empty(),
        "a committed write is published though its request timed out:\n{}",
        missing.join("\n")
    );
}

// --- Panics ----------------------------------------------------------------

/// Posts a minimal PNG as the avatar over real HTTP.
async fn upload_avatar(
    addr: SocketAddr,
    cookie: &str,
) -> Result<reqwest::Response, reqwest::Error> {
    const BOUNDARY: &str = "netrollboundary";
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRpixels";
    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"me.png\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: image/png\r\n\r\n");
    body.extend_from_slice(PNG);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    reqwest::Client::new()
        .post(format!("http://{addr}/api/accounts/me/avatar"))
        .header("cookie", cookie)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(body)
        .send()
        .await
}

#[tokio::test]
async fn a_panicking_handler_answers_a_problem_json_500_and_the_server_keeps_serving() {
    let app =
        test_app_configured(|state| state.with_avatar_store(Arc::new(PanickingAvatarStore))).await;
    let cookie = sign_in_consent_callsign(&app, "panic@example.com", "w1aw").await;
    let addr = app.serve().await;

    let answered = tokio::time::timeout(WAIT, upload_avatar(addr, &cookie)).await;
    assert!(answered.is_ok(), "the request answers within {WAIT:?}");
    let response = answered.unwrap();
    assert!(
        response.is_ok(),
        "a panicking handler still answers instead of dropping the connection: {response:?}"
    );
    let response = response.unwrap();
    assert_eq!(response.status().as_u16(), 500);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
    let raw = response.text().await.expect("body");
    assert!(
        !raw.contains(PANIC_PAYLOAD),
        "the panic payload never reaches the client"
    );
    let body: Value = serde_json::from_str(&raw).expect("problem body");
    assert_eq!(body["type"], "/errors/internal");

    let next = reqwest::get(format!("http://{addr}/healthz"))
        .await
        .expect("the server still answers");
    assert_eq!(next.status().as_u16(), 200, "the next request is served");
}

// --- The inbound frame cap -------------------------------------------------

/// Each socket of one live session, opened past its snapshot: the owner's and
/// a public one.
async fn both_sockets(app: &TestApp, addr: SocketAddr) -> (Uuid, Vec<(&'static str, WsStream)>) {
    let (owner, session_id) = owner_and_live_session(app).await;
    let owned = live_socket(addr, &owner_path(session_id), Some(&owner)).await;
    let public = live_socket(addr, &public_path(session_id), None).await;
    (session_id, vec![("owner", owned), ("public", public)])
}

#[tokio::test]
async fn a_message_exactly_at_the_cap_leaves_both_sockets_live() {
    let app = test_app_configured(|state| state).await;
    let addr = app.serve().await;
    let (session_id, sockets) = both_sockets(&app, addr).await;

    for (name, mut ws) in sockets {
        ws.send(Message::Text("a".repeat(MAX_INBOUND_WS_BYTES).into()))
            .await
            .expect("send an at-cap frame");
        assert!(
            still_delivers(&app, &mut ws, session_id).await,
            "the {name} socket ignores an at-cap frame and keeps streaming"
        );
    }
}

#[tokio::test]
async fn a_message_one_byte_over_the_cap_ends_both_sockets() {
    let app = test_app_configured(|state| state).await;
    let addr = app.serve().await;
    let (_session_id, sockets) = both_sockets(&app, addr).await;

    for (name, mut ws) in sockets {
        ws.send(Message::Binary(vec![b'a'; MAX_INBOUND_WS_BYTES + 1].into()))
            .await
            .expect("send an over-cap frame");
        assert!(
            socket_ends_within(&mut ws, Duration::from_secs(2)).await,
            "the {name} socket ends on an over-cap frame"
        );
    }
}

#[tokio::test]
async fn a_message_over_the_cap_in_under_cap_fragments_ends_both_sockets() {
    let app = test_app_configured(|state| state).await;
    let addr = app.serve().await;
    let (_session_id, sockets) = both_sockets(&app, addr).await;
    // Each fragment passes the frame cap; only the assembled message is over.
    let half = MAX_INBOUND_WS_BYTES / 2 + 1;

    for (name, mut ws) in sockets {
        ws.send(Message::Frame(Frame::message(
            vec![b'a'; half],
            OpCode::Data(Data::Text),
            false,
        )))
        .await
        .expect("send the first fragment");
        ws.send(Message::Frame(Frame::message(
            vec![b'a'; half],
            OpCode::Data(Data::Continue),
            true,
        )))
        .await
        .expect("send the last fragment");
        assert!(
            socket_ends_within(&mut ws, Duration::from_secs(2)).await,
            "the {name} socket ends on an over-cap message"
        );
    }
}

#[tokio::test]
async fn a_frame_header_announcing_more_than_the_cap_ends_both_sockets_before_its_payload() {
    let app = test_app_configured(|state| state).await;
    let addr = app.serve().await;
    let (_session_id, sockets) = both_sockets(&app, addr).await;
    // A masked binary frame claiming 1 MiB, followed by only a sliver of it: a
    // server that waits for the payload before judging the size never ends.
    let mut header = vec![0x82, 0x80 | 127];
    header.extend_from_slice(&(1_u64 << 20).to_be_bytes());
    header.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);
    header.extend_from_slice(&[0_u8; 16]);

    for (name, mut ws) in sockets {
        match ws.get_mut() {
            MaybeTlsStream::Plain(tcp) => tcp.write_all(&header).await.expect("write raw"),
            _ => panic!("the test server is plain TCP"),
        }
        assert!(
            socket_ends_within(&mut ws, Duration::from_secs(2)).await,
            "the {name} socket ends on the header alone"
        );
    }
}

#[tokio::test]
async fn an_over_cap_frame_on_the_owner_socket_still_runs_its_disconnect_cleanup() {
    let app = test_app_configured(|state| state).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let owner_id = account_id(&app.pool, "w1aw").await;
    let addr = app.serve().await;
    let mut ws = live_socket(addr, &owner_path(session_id), Some(&owner)).await;
    let check_in_id = Uuid::now_v7();
    app.state.live.session_locks.acquire(
        session_id,
        check_in_id,
        owner_id,
        "W1AW",
        wall_now_millis(),
    );

    ws.send(Message::Binary(vec![b'a'; MAX_INBOUND_WS_BYTES + 1].into()))
        .await
        .expect("send an over-cap frame");

    assert!(
        socket_ends_within(&mut ws, Duration::from_secs(2)).await,
        "arranged: the over-cap frame ends the socket"
    );
    let locks = app.state.live.session_locks.clone();
    assert!(
        eventually(|| {
            let locks = locks.clone();
            async move {
                locks
                    .holder(session_id, check_in_id, wall_now_millis())
                    .is_none()
            }
        })
        .await,
        "the owner's soft-locks are released when the socket ends"
    );
}

// --- The live-socket cap ---------------------------------------------------

#[tokio::test]
async fn the_instance_wide_cap_refuses_the_next_upgrade_on_either_route_until_a_socket_closes() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(2, 64)).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve().await;
    let mut owned = live_socket(addr, &owner_path(session_id), Some(&owner)).await;
    let _public = live_socket(addr, &public_path(session_id), None).await;

    assert_socket_limit(
        upgrade(addr, &public_path(session_id), None, None, None).await,
        "a third socket on the public route",
    );
    assert_socket_limit(
        upgrade(addr, &owner_path(session_id), Some(&owner), None, None).await,
        "a third socket on the owner route",
    );

    owned.close(None).await.expect("close the owner socket");
    let admitted = eventually(|| async {
        upgrade(addr, &public_path(session_id), None, None, None)
            .await
            .is_ok()
    })
    .await;
    assert!(admitted, "a closed socket's slot admits a new upgrade");
}

#[tokio::test]
async fn the_per_client_cap_refuses_that_client_and_admits_another() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(64, 1)).await;
    let (_owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve_with_peers().await;
    let path = public_path(session_id);
    let _first = upgrade_from("127.0.0.2", addr, &path, None)
        .await
        .expect("the client's first socket upgrades");

    assert_socket_limit(
        upgrade_from("127.0.0.2", addr, &path, None).await,
        "the same client's second socket",
    );
    assert!(
        upgrade_from("127.0.0.3", addr, &path, None).await.is_ok(),
        "another client is still admitted"
    );
}

#[tokio::test]
async fn origin_and_authorization_refusals_come_before_a_full_cap() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(1, 64)).await;
    let (_owner, session_id) = owner_and_live_session(&app).await;
    let stranger = sign_in_consent_callsign(&app, "stranger@example.com", "k1abc").await;
    let addr = app.serve().await;
    let _filling = live_socket(addr, &public_path(session_id), None).await;

    let cross_origin = refusal(
        upgrade(
            addr,
            &public_path(session_id),
            None,
            Some("https://evil.example"),
            None,
        )
        .await,
    );
    assert_eq!(
        cross_origin.map(|refused| refused.status),
        Some(403),
        "a cross-origin upgrade is refused for its origin, cap or no cap"
    );
    let not_staff =
        refusal(upgrade(addr, &owner_path(session_id), Some(&stranger), None, None).await);
    assert_eq!(
        not_staff.map(|refused| refused.status),
        Some(403),
        "a non-staff upgrade is refused for its authorization, cap or no cap"
    );
}

#[tokio::test]
async fn the_per_client_cap_counts_a_client_across_both_routes() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(64, 1)).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve_with_peers().await;
    let _public = upgrade_from("127.0.0.2", addr, &public_path(session_id), None)
        .await
        .expect("the client's public socket upgrades");

    // Forwarding a fresh address proves the owner route keys on the peer too.
    assert_socket_limit(
        upgrade_from_as(
            "127.0.0.2",
            addr,
            &owner_path(session_id),
            Some("203.0.113.9"),
            Some(&owner),
        )
        .await,
        "the same client's socket on the owner route",
    );
    assert!(
        upgrade_from_as(
            "127.0.0.3",
            addr,
            &owner_path(session_id),
            None,
            Some(&owner)
        )
        .await
        .is_ok(),
        "another client is still admitted on the owner route"
    );
}

#[tokio::test]
async fn the_per_client_cap_counts_an_ipv6_64_as_one_client() {
    // Loopback offers one IPv6 address, so the /64s arrive as the clients a
    // trusted loopback proxy forwards; the unset reading's /64 is unit-tested.
    let proxies = netroll_app::config::resolve_trusted_proxies(Some("127.0.0.0/8".into()))
        .expect("a loopback proxy range");
    let app = test_app_configured(|state| {
        state
            .with_trusted_proxies(proxies)
            .with_socket_caps_for_tests(64, 1)
    })
    .await;
    let (_owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve_with_peers().await;
    let path = public_path(session_id);
    let _first = upgrade_from("127.0.0.2", addr, &path, Some("2001:db8:0:1::1"))
        .await
        .expect("the first address upgrades");

    assert_socket_limit(
        upgrade_from("127.0.0.2", addr, &path, Some("2001:db8:0:1::2")).await,
        "a second address in the same /64",
    );
    assert!(
        upgrade_from("127.0.0.2", addr, &path, Some("2001:db8:0:2::1"))
            .await
            .is_ok(),
        "an address in another /64 is another client"
    );
}

#[tokio::test]
async fn an_unauthenticated_owner_upgrade_is_refused_for_that_before_a_full_cap() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(1, 64)).await;
    let (_owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve().await;
    let _filling = live_socket(addr, &public_path(session_id), None).await;
    assert_socket_limit(
        upgrade(addr, &public_path(session_id), None, None, None).await,
        "arranged: the cap is full",
    );

    let no_cookie = refusal(upgrade(addr, &owner_path(session_id), None, None, None).await);

    assert_eq!(
        no_cookie.map(|refused| refused.status),
        Some(401),
        "a caller with no session is refused for that, cap or no cap"
    );
}

#[tokio::test]
async fn an_owner_upgrade_to_an_unknown_session_is_refused_for_that_before_a_full_cap() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(1, 64)).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve().await;
    let _filling = live_socket(addr, &public_path(session_id), None).await;
    assert_socket_limit(
        upgrade(addr, &public_path(session_id), None, None, None).await,
        "arranged: the cap is full",
    );

    let unknown =
        refusal(upgrade(addr, &owner_path(Uuid::now_v7()), Some(&owner), None, None).await);

    assert_eq!(
        unknown.map(|refused| refused.status),
        Some(404),
        "a session that does not exist is refused for that, cap or no cap"
    );
}

/// Blocks until a statement of this database waits on a lock.
async fn blocked_on_a_lock(pool: &PgPool) {
    let waiting = eventually(|| async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity
              WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .expect("read pg_stat_activity")
            > 0
    })
    .await;
    assert!(
        waiting,
        "a statement blocks on the held lock within {WAIT:?}"
    );
}

#[tokio::test]
async fn an_upgrade_whose_handshake_never_completes_frees_its_slot() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(1, 64)).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve().await;
    // The owner upgrade reads the session before it takes its slot, so holding
    // the table parks the handler while the client goes away.
    let mut hold = app.pool.begin().await.expect("begin");
    sqlx::query("LOCK TABLE net_sessions IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *hold)
        .await
        .expect("hold the sessions table");
    let mut client = tokio::net::TcpStream::connect(addr).await.expect("connect");
    // One byte past the request keeps the server's read buffer non-empty, so
    // it does not look for the disconnect while the handler is parked; the
    // reset then fails the 101's write, after the slot is taken.
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Cookie: {owner}\r\n\r\nX",
        owner_path(session_id)
    );
    client
        .write_all(request.as_bytes())
        .await
        .expect("send the upgrade request");
    blocked_on_a_lock(&app.pool).await;
    client.set_zero_linger().expect("reset on close");
    drop(client);
    tokio::time::sleep(Duration::from_millis(200)).await;

    hold.rollback().await.expect("release the sessions table");
    let pool = app.pool.clone();
    let unparked = eventually(|| async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity
              WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&pool)
        .await
        .expect("read pg_stat_activity")
            == 0
    })
    .await;
    assert!(unparked, "arranged: the parked upgrade is past the lock");
    // Nothing reports the parked handler finishing: its client is gone. A
    // probe sent before it took its slot would take the one slot itself, and
    // the handler would then be refused instead of leaking.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let admitted = eventually(|| async {
        upgrade(addr, &public_path(session_id), None, None, None)
            .await
            .is_ok()
    })
    .await;
    assert!(
        admitted,
        "a slot taken for a handshake that never completed is free again"
    );
}

// --- The owner reserve -------------------------------------------------------

#[tokio::test]
async fn the_public_route_stops_at_three_quarters_of_the_cap_and_the_owner_route_uses_the_rest() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(4, 64)).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve().await;
    let mut public = Vec::new();
    for _ in 0..3 {
        public.push(live_socket(addr, &public_path(session_id), None).await);
    }

    assert_socket_limit(
        upgrade(addr, &public_path(session_id), None, None, None).await,
        "a fourth public socket under a cap of four",
    );
    let owned = upgrade(addr, &owner_path(session_id), Some(&owner), None, None).await;
    assert!(
        owned.is_ok(),
        "the reserve admits net control while the public route is refused"
    );
    assert_socket_limit(
        upgrade(addr, &owner_path(session_id), Some(&owner), None, None).await,
        "an owner socket past the instance-wide cap",
    );
}

#[tokio::test]
async fn owner_sockets_count_toward_the_public_routes_ceiling() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(4, 64)).await;
    let (owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve().await;
    let mut owned = Vec::new();
    for _ in 0..3 {
        owned.push(live_socket(addr, &owner_path(session_id), Some(&owner)).await);
    }

    assert_socket_limit(
        upgrade(addr, &public_path(session_id), None, None, None).await,
        "a public socket once owner sockets hold three quarters of the cap",
    );
    assert!(
        upgrade(addr, &owner_path(session_id), Some(&owner), None, None)
            .await
            .is_ok(),
        "the last quarter is still the owner route's"
    );
}

// --- The cap's client key ----------------------------------------------------

#[tokio::test]
async fn one_peer_fills_its_sixty_four_sockets_whatever_address_each_one_forwards() {
    let app = test_app_configured(|state| state).await;
    let (_owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve_with_peers().await;
    let path = public_path(session_id);
    let mut held = Vec::new();
    for nth in 1..=64 {
        let forwarded = format!("203.0.113.{nth}");
        let socket = upgrade_from("127.0.0.2", addr, &path, Some(&forwarded)).await;
        assert!(socket.is_ok(), "arranged: socket {nth} of 64 is admitted");
        held.push(socket);
    }

    assert_socket_limit(
        upgrade_from("127.0.0.2", addr, &path, Some("203.0.113.200")).await,
        "the peer's sixty-fifth socket, forwarding a fresh address",
    );
    assert!(
        upgrade_from("127.0.0.3", addr, &path, None).await.is_ok(),
        "another peer is still admitted"
    );
}

#[tokio::test]
async fn a_peer_forwarding_another_peers_address_does_not_spend_that_peers_share() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(64, 1)).await;
    let (_owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve_with_peers().await;
    let path = public_path(session_id);
    let _squatting = upgrade_from("127.0.0.3", addr, &path, Some("127.0.0.2"))
        .await
        .expect("arranged: the forwarding peer's socket upgrades");

    assert!(
        upgrade_from("127.0.0.2", addr, &path, None).await.is_ok(),
        "the named peer still has its own share"
    );
    assert_socket_limit(
        upgrade_from("127.0.0.3", addr, &path, Some("127.0.0.4")).await,
        "the forwarding peer's second socket",
    );
}

#[tokio::test]
async fn without_a_peer_address_every_socket_shares_one_key_whatever_it_forwards() {
    let app = test_app_configured(|state| state.with_socket_caps_for_tests(64, 1)).await;
    let (_owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve().await;
    let path = public_path(session_id);
    let _first = upgrade(addr, &path, None, None, Some("203.0.113.1"))
        .await
        .expect("arranged: the first socket upgrades");

    assert_socket_limit(
        upgrade(addr, &path, None, None, Some("203.0.113.2")).await,
        "a second socket forwarding another address, with no peer to key on",
    );
}

#[tokio::test]
async fn behind_a_trusted_proxy_the_forwarded_client_is_still_the_key() {
    let proxies = netroll_app::config::resolve_trusted_proxies(Some("127.0.0.0/8".into()))
        .expect("a loopback proxy range");
    let app = test_app_configured(|state| {
        state
            .with_trusted_proxies(proxies)
            .with_socket_caps_for_tests(64, 1)
    })
    .await;
    let (_owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve_with_peers().await;
    let path = public_path(session_id);
    let _first = upgrade_from("127.0.0.2", addr, &path, Some("203.0.113.1"))
        .await
        .expect("arranged: the first client's socket upgrades");

    assert_socket_limit(
        upgrade_from("127.0.0.2", addr, &path, Some("203.0.113.1")).await,
        "the same forwarded client's second socket",
    );
    assert!(
        upgrade_from("127.0.0.2", addr, &path, Some("203.0.113.2"))
            .await
            .is_ok(),
        "another client behind the same proxy is still admitted"
    );
}

// --- The ruled production values ---------------------------------------------

#[tokio::test]
async fn an_unconfigured_server_carries_the_ruled_request_bound_and_frame_cap() {
    let app = test_app_configured(|state| state).await;

    assert_eq!(app.state.runtime.request_timeout, Duration::from_secs(30));
    assert_eq!(
        netroll_app::http::bounds::REQUEST_TIMEOUT,
        Duration::from_secs(30)
    );
    assert_eq!(MAX_INBOUND_WS_BYTES, 4096);
}

#[tokio::test]
async fn an_unconfigured_server_refuses_one_clients_sixty_fifth_socket() {
    let app = test_app_configured(|state| state).await;
    let (_owner, session_id) = owner_and_live_session(&app).await;
    let addr = app.serve().await;
    let path = public_path(session_id);
    let mut held = Vec::new();
    for nth in 1..=64 {
        let socket = upgrade(addr, &path, None, None, Some("203.0.113.1")).await;
        assert!(socket.is_ok(), "socket {nth} of 64 is admitted");
        held.push(socket);
    }

    assert_socket_limit(
        upgrade(addr, &path, None, None, Some("203.0.113.1")).await,
        "the client's sixty-fifth socket",
    );
}
