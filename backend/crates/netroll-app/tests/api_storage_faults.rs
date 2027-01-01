// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! A storage fault answers by its kind (503 when the database is unreachable,
//! 500 otherwise) and leaves one line naming its class and where it happened,
//! never the row it failed on: through the router, the maintenance loops and
//! the live sockets.

mod support;

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode, header};
use futures_util::StreamExt;
use netroll_app::config::pool_options;
use netroll_domain::ports::{AvatarStore, AvatarStoreError, BoxFuture};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use support::accounts::sign_in_consent_callsign;
use support::app::{TestApp, test_app};
use support::log_capture::{self, LogCapture};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;
use tracing::Level;
use uuid::Uuid;

/// Every bounded wait in this file: a hang fails the test instead of the suite.
const WAIT: Duration = Duration::from_secs(5);

/// The pool's acquire timeout in the pool-timeout test, well inside `WAIT`.
const SHORT_ACQUIRE: Duration = Duration::from_millis(300);

/// A value no log line may ever carry: it reaches Postgres only as row data.
const SENTINEL_TITLE: &str = "ZzSentinelTitle7c4eZz";

/// The test-only constraint the sentinel violates; its name is in Postgres's
/// message, so it must not reach a log line either.
const SENTINEL_CONSTRAINT: &str = "zz_refuse_sentinel_title";

/// A well-formed magic-link token that names no link: the sign-in reads
/// storage for it before it can refuse.
const UNKNOWN_TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// A payload no log line may carry: the panic test's marker.
const PANIC_PAYLOAD: &str = "storage-fault-panic-payload-91d2";

// --- Fakes -----------------------------------------------------------------

/// Panics on every write: a handler bug the panic guard contains.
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

// --- Harness ---------------------------------------------------------------

impl TestApp {
    /// Binds a real server on this app's state.
    async fn serve(&self) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let router = self.router();
        tokio::spawn(async move {
            axum::serve(listener, router.into_make_service())
                .await
                .expect("serve");
        });
        addr
    }
}

fn request(method: &str, uri: &str, body: Option<Value>, cookie: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    builder
        .body(match body {
            Some(v) => Body::from(v.to_string()),
            None => Body::empty(),
        })
        .expect("build request")
}

/// What a test reads off one answer: status, problem type, detail and
/// `Retry-After`.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: u16,
    problem_type: Option<String>,
    detail: Option<String>,
    retry_after: Option<String>,
}

async fn answer(response: Response<Body>) -> Answer {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(header::RETRY_AFTER)
        .map(|value| value.to_str().expect("ascii").to_owned());
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Answer {
        status,
        problem_type: body["type"].as_str().map(str::to_owned),
        detail: body["detail"].as_str().map(str::to_owned),
        retry_after,
    }
}

async fn send(router: Router, request: Request<Body>) -> Answer {
    let response = tokio::time::timeout(WAIT, router.oneshot(request))
        .await
        .expect("the request answers within WAIT")
        .expect("route request");
    answer(response).await
}

/// The answer a storage fault the client should retry gets.
fn storage_unavailable() -> Answer {
    Answer {
        status: 503,
        problem_type: Some("/errors/storage-unavailable".to_owned()),
        detail: None,
        retry_after: Some("5".to_owned()),
    }
}

/// Signs in, records consent, reserves a callsign: the full owner gate.
async fn sign_in(app: &TestApp, email: &str, callsign: &str) -> String {
    // Four requests, each of which may take WAIT.
    tokio::time::timeout(4 * WAIT, sign_in_consent_callsign(app, email, callsign))
        .await
        .expect("arranged: signed in")
}

fn net_body(title: &str) -> Value {
    json!({
        "title": title,
        "connections": [
            { "kind": "hf", "plannedFrequencyHz": 14_230_000, "band": "20m", "mode": "ssb" }
        ],
        "netCategory": "traffic",
        "netType": "open"
    })
}

/// One owner and one live session; returns the session id.
async fn live_session(app: &TestApp) -> Uuid {
    let owner = sign_in(app, "owner@example.com", "w1aw").await;
    let response = app
        .router()
        .oneshot(request(
            "POST",
            "/api/net-definitions",
            Some(net_body("Sunday Traffic Net")),
            Some(&owner),
        ))
        .await
        .expect("route");
    assert_eq!(response.status(), StatusCode::CREATED, "arranged: a net");
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body: Value = serde_json::from_slice(&bytes).expect("json");
    let definition_id = body["id"].as_str().expect("id").to_owned();
    let response = app
        .router()
        .oneshot(request(
            "POST",
            "/api/net-sessions",
            Some(json!({ "definitionId": definition_id })),
            Some(&owner),
        ))
        .await
        .expect("route");
    assert_eq!(response.status(), StatusCode::CREATED, "arranged: live");
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body: Value = serde_json::from_slice(&bytes).expect("json");
    Uuid::parse_str(body["id"].as_str().expect("session id")).expect("uuid")
}

async fn eventually<F, Fut>(check: F) -> bool
where
    F: Fn() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if check().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Asserts no line, at any level, carries what sqlx renders for the fault a
/// closed pool injects. Computed from the error, so it pins no copy.
fn assert_no_closed_pool_text(capture: &LogCapture) {
    let rendered = sqlx::Error::PoolClosed.to_string();
    let logged = capture.text();
    assert!(
        !logged.contains(&rendered),
        "the error's own text reached the log:\n{logged}"
    );
}

/// The single error line a faulting request left, asserted to be the only one.
fn the_one_error_line(capture: &LogCapture) -> log_capture::CapturedEvent {
    let errors: Vec<_> = capture
        .events()
        .into_iter()
        .filter(|event| event.level == Level::ERROR)
        .collect();
    assert_eq!(
        errors.len(),
        1,
        "exactly one error line for the request: {errors:#?}"
    );
    errors.into_iter().next().expect("one line")
}

// --- The router: what a fault answers and logs -----------------------------

#[tokio::test]
async fn a_pool_timeout_answers_503_and_logs_its_class_and_route() {
    let app = TestApp::build(pool_options(1, SHORT_ACQUIRE), |state| state).await;
    let _held = app
        .pool
        .acquire()
        .await
        .expect("hold the pool's one connection");

    let capture = LogCapture::start();
    let answered = send(
        app.router(),
        request(
            "POST",
            "/api/sessions",
            Some(json!({ "token": UNKNOWN_TOKEN })),
            None,
        ),
    )
    .await;

    assert_eq!(answered, storage_unavailable());
    let line = the_one_error_line(&capture);
    assert_eq!(line.field("class"), Some("pool-timeout"));
    assert_eq!(line.field("route"), Some("/api/sessions"));
    assert_eq!(line.field("method"), Some("POST"));
    assert_eq!(line.field("sqlstate"), None, "no database error, no code");
}

#[tokio::test]
async fn a_closed_pool_answers_503_and_logs_its_class() {
    let app = test_app().await;
    app.pool.close().await;

    let capture = LogCapture::start();
    let answered = send(
        app.router(),
        request(
            "POST",
            "/api/sessions",
            Some(json!({ "token": UNKNOWN_TOKEN })),
            None,
        ),
    )
    .await;

    assert_eq!(answered, storage_unavailable());
    let line = the_one_error_line(&capture);
    assert_eq!(line.field("class"), Some("pool-closed"));
    assert_eq!(line.field("route"), Some("/api/sessions"));
    assert_no_closed_pool_text(&capture);
}

/// the route is the matched template, never the requested path.
#[tokio::test]
async fn the_logged_route_is_the_matched_template_not_the_requested_path() {
    let app = test_app().await;
    app.pool.close().await;
    let id = Uuid::now_v7();

    let capture = LogCapture::start();
    let answered = send(
        app.router(),
        request("GET", &format!("/api/net-sessions/{id}/live"), None, None),
    )
    .await;

    assert_eq!(answered, storage_unavailable());
    let line = the_one_error_line(&capture);
    assert_eq!(line.field("route"), Some("/api/net-sessions/{id}/live"));
    assert_eq!(line.field("method"), Some("GET"));
    assert!(
        !capture.text().contains(&id.to_string()),
        "the requested path reached the log"
    );
}

#[tokio::test]
async fn a_query_terminated_mid_flight_answers_503() {
    let app = test_app().await;
    let cookie = sign_in(&app, "op@example.com", "w1aw").await;
    let account: Uuid = sqlx::query_scalar("SELECT id FROM accounts WHERE callsign = 'W1AW'")
        .fetch_one(&app.pool)
        .await
        .expect("account id");

    // A held row lock stalls the callsign write, so its backend can be
    // terminated while the query is in flight.
    let mut holder = app.pool.begin().await.expect("begin");
    let holder_pid = backend_pid(&mut holder).await;
    sqlx::query("SELECT 1 FROM accounts WHERE id = $1 FOR UPDATE")
        .bind(account)
        .execute(&mut *holder)
        .await
        .expect("lock the account row");
    let router = app.router();
    let stalled = tokio::spawn(async move {
        send(
            router,
            request(
                "PUT",
                "/api/accounts/me/callsign",
                Some(json!({ "callsign": "k2abc" })),
                Some(&cookie),
            ),
        )
        .await
    });
    let writer = a_backend_waiting_on_a_lock(&app.pool, holder_pid).await;
    terminate(&app.pool, writer).await;

    let answered = stalled.await.expect("the request task");
    holder.rollback().await.expect("release the lock");
    assert_eq!(answered, storage_unavailable());
}

#[tokio::test]
async fn a_constraint_error_answers_500_and_no_row_text_reaches_the_log() {
    let app = test_app().await;
    let cookie = sign_in(&app, "owner@example.com", "w1aw").await;
    // Literal, because sqlx refuses a formatted statement; the two constants
    // below spell the same names.
    sqlx::query(
        "ALTER TABLE net_definitions ADD CONSTRAINT zz_refuse_sentinel_title
         CHECK (title <> 'ZzSentinelTitle7c4eZz')",
    )
    .execute(&app.pool)
    .await
    .expect("arranged: a constraint only the sentinel violates");

    let capture = LogCapture::start();
    let answered = send(
        app.router(),
        request(
            "POST",
            "/api/net-definitions",
            Some(net_body(SENTINEL_TITLE)),
            Some(&cookie),
        ),
    )
    .await;

    assert_eq!(answered.status, 500);
    assert_eq!(answered.problem_type.as_deref(), Some("/errors/internal"));
    assert_eq!(answered.retry_after, None);
    let line = the_one_error_line(&capture);
    assert_eq!(line.field("class"), Some("constraint"));
    assert_eq!(line.field("sqlstate"), Some("23514"));
    assert_eq!(line.field("route"), Some("/api/net-definitions"));
    assert_eq!(line.field("method"), Some("POST"));
    let logged = capture.text();
    assert!(
        !logged.contains(SENTINEL_TITLE),
        "the failing row reached the log:\n{logged}"
    );
    assert!(
        !logged.contains(SENTINEL_CONSTRAINT),
        "Postgres's message reached the log:\n{logged}"
    );
}

#[tokio::test]
async fn a_panic_answers_500_and_logs_its_class_and_route_but_never_its_payload() {
    let app = TestApp::build(PgPoolOptions::new(), |state| {
        state.with_avatar_store(Arc::new(PanickingAvatarStore))
    })
    .await;
    let cookie = sign_in(&app, "panic@example.com", "w1aw").await;
    const BOUNDARY: &str = "netrollboundary";
    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"me.png\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: image/png\r\n\r\n");
    body.extend_from_slice(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRpixels");
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let upload = Request::builder()
        .method("POST")
        .uri("/api/accounts/me/avatar")
        .header(header::COOKIE, &cookie)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .expect("build request");

    let capture = LogCapture::start();
    let answered = send(app.router(), upload).await;

    assert_eq!(answered.status, 500);
    assert_eq!(answered.problem_type.as_deref(), Some("/errors/internal"));
    let line = the_one_error_line(&capture);
    assert_eq!(line.field("class"), Some("panic"));
    assert_eq!(line.field("route"), Some("/api/accounts/me/avatar"));
    assert_eq!(line.field("method"), Some("POST"));
    assert!(
        line.field("reason")
            .is_some_and(|reason| !reason.is_empty()),
        "the line says why, in the server's own fixed words: {line:?}"
    );
    assert!(!capture.text().contains(PANIC_PAYLOAD), "payload logged");
}

#[tokio::test]
async fn an_answer_that_is_not_a_fault_logs_no_error_line() {
    let app = test_app().await;
    let capture = LogCapture::start();
    let answered = send(
        app.router(),
        request(
            "POST",
            "/api/sessions",
            Some(json!({ "token": UNKNOWN_TOKEN })),
            None,
        ),
    )
    .await;
    assert_eq!(answered.status, 401, "arranged: an unknown magic link");
    assert!(
        capture
            .events()
            .iter()
            .all(|event| event.level != Level::ERROR),
        "a refusal is not a fault"
    );
}

// --- The maintenance loops: a failed tick names its loop and class ---------

/// Every loop and executor whose failure leaves a line, by the `loop`
/// field its line carries.
const LOOPS: [&str; 7] = [
    "deletion-finalizer",
    "ownerless-archive",
    "occurrence-materializer",
    "presence-monitor",
    "token-retention",
    "delivery-sweep",
    "delivery-executor",
];

#[tokio::test]
async fn every_loop_that_fails_a_tick_logs_its_name_and_class() {
    let app = test_app().await;
    let state = app.state.clone();
    app.pool.close().await;

    let capture = LogCapture::start();
    netroll_app::finalizer::spawn_deletion_finalizer(
        state.identity.accounts.clone(),
        state.nets.net_definitions.clone(),
        state.runtime.clock.clone(),
        state.runtime.avatar_store.clone(),
    );
    netroll_app::occurrence_spawner::spawn_occurrence_materializer(
        state.nets.schedules.clone(),
        state.runtime.clock.clone(),
    );
    netroll_app::presence_monitor::spawn_session_presence_monitor(
        state.live.net_sessions.clone(),
        state.commit_publisher(),
        state.live.session_presence.clone(),
        state.runtime.clock.clone(),
        state.delivery_service(),
    );
    netroll_app::retention::spawn_retention_pruner(
        state.identity.magic_links.clone(),
        state.identity.sessions.clone(),
        state.identity.email_changes.clone(),
        state.runtime.clock.clone(),
        1_000,
    );
    netroll_app::delivery_sweeper::spawn_delivery_sweeper(
        state.delivery.delivery_jobs.clone(),
        state.delivery_service(),
        state.runtime.clock.clone(),
    );
    state
        .delivery_service()
        .spawn_for_closed_session(Uuid::now_v7())
        .await
        .expect("the close-time task ends");

    let logged = |name: &'static str| !capture.with_field(Level::ERROR, "loop", name).is_empty();
    let all_logged = eventually(|| async { LOOPS.iter().all(|name| logged(name)) }).await;
    let missing: Vec<_> = LOOPS.iter().filter(|name| !logged(name)).collect();
    assert!(all_logged, "no line for {missing:?}");
    for name in LOOPS {
        for line in capture.with_field(Level::ERROR, "loop", name) {
            assert_eq!(line.field("class"), Some("pool-closed"), "{name}: {line:?}");
        }
    }
    assert_no_closed_pool_text(&capture);
}

/// The close-time task is not a tick: its line names the session whose
/// summary is still owed.
#[tokio::test]
async fn a_close_time_delivery_that_fails_names_its_session() {
    let app = test_app().await;
    let state = app.state.clone();
    app.pool.close().await;
    let session_id = Uuid::now_v7();

    let capture = LogCapture::start();
    state
        .delivery_service()
        .spawn_for_closed_session(session_id)
        .await
        .expect("the close-time task ends");

    let lines = capture.with_field(Level::ERROR, "loop", "delivery-executor");
    assert_eq!(lines.len(), 1, "one line for the one failure: {lines:#?}");
    assert_eq!(lines[0].field("class"), Some("pool-closed"));
    assert_eq!(
        lines[0].field("net_session_id"),
        Some(session_id.to_string().as_str())
    );
    assert_no_closed_pool_text(&capture);
}

/// A close-time claim the database refuses names its class and SQLSTATE too,
/// so the line is read from the error and not assumed from the pool.
#[tokio::test]
async fn a_close_time_delivery_the_database_refuses_logs_its_class_and_sqlstate() {
    let app = test_app().await;
    sqlx::query("ALTER TABLE net_delivery_jobs RENAME TO zz_net_delivery_jobs_gone")
        .execute(&app.pool)
        .await
        .expect("arranged: the claim's table is gone");
    let session_id = Uuid::now_v7();

    let capture = LogCapture::start();
    app.state
        .delivery_service()
        .spawn_for_closed_session(session_id)
        .await
        .expect("the close-time task ends");

    let lines = capture.with_field(Level::ERROR, "loop", "delivery-executor");
    assert_eq!(lines.len(), 1, "one line for the one failure: {lines:#?}");
    assert_eq!(lines[0].field("class"), Some("query"));
    assert_eq!(lines[0].field("sqlstate"), Some("42P01"));
    assert_eq!(
        lines[0].field("net_session_id"),
        Some(session_id.to_string().as_str())
    );
}

// --- The live sockets: a failed read is logged before the close ------------

#[tokio::test]
async fn a_socket_whose_snapshot_read_fails_logs_its_class_and_closes() {
    let app = test_app().await;
    let session_id = live_session(&app).await;
    let addr = app.serve().await;
    app.pool.close().await;

    let capture = LogCapture::start();
    let mut client = format!("ws://{addr}/api/net-sessions/{session_id}/live/ws")
        .into_client_request()
        .expect("client request");
    client.headers_mut().insert(
        header::ORIGIN,
        "http://localhost:5173".parse().expect("origin"),
    );
    let (mut socket, _) = tokio::time::timeout(WAIT, tokio_tungstenite::connect_async(client))
        .await
        .expect("the handshake answers within WAIT")
        .expect("the upgrade needs no storage");

    let closed = tokio::time::timeout(WAIT, async {
        loop {
            match socket.next().await {
                None | Some(Err(_)) => return true,
                Some(Ok(message)) if message.is_close() => return true,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(closed, "the socket closes");
    let lines = capture.with_field(Level::WARN, "class", "pool-closed");
    assert_eq!(
        lines.len(),
        1,
        "one warn line for the failed read: {lines:#?}"
    );
    assert_eq!(
        lines[0].field("net_session_id"),
        Some(session_id.to_string().as_str())
    );
    assert_no_closed_pool_text(&capture);
}

/// One owner, one live session: the owner's cookie and the session id.
async fn owned_live_session(app: &TestApp) -> (String, Uuid) {
    let owner = sign_in(app, "owner@example.com", "w1aw").await;
    let response = app
        .router()
        .oneshot(request(
            "POST",
            "/api/net-definitions",
            Some(net_body("Sunday Traffic Net")),
            Some(&owner),
        ))
        .await
        .expect("route");
    assert_eq!(response.status(), StatusCode::CREATED, "arranged: a net");
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body: Value = serde_json::from_slice(&bytes).expect("json");
    let definition_id = body["id"].as_str().expect("id").to_owned();
    let response = app
        .router()
        .oneshot(request(
            "POST",
            "/api/net-sessions",
            Some(json!({ "definitionId": definition_id })),
            Some(&owner),
        ))
        .await
        .expect("route");
    assert_eq!(response.status(), StatusCode::CREATED, "arranged: live");
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body: Value = serde_json::from_slice(&bytes).expect("json");
    let id = Uuid::parse_str(body["id"].as_str().expect("session id")).expect("uuid");
    (owner, id)
}

type ClientSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Opens a browser-shaped socket on `path`, signed in when `cookie` is given.
async fn open_socket(addr: SocketAddr, path: &str, cookie: Option<&str>) -> ClientSocket {
    let mut client = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("client request");
    client.headers_mut().insert(
        header::ORIGIN,
        "http://localhost:5173".parse().expect("origin"),
    );
    if let Some(cookie) = cookie {
        client
            .headers_mut()
            .insert(header::COOKIE, cookie.parse().expect("cookie"));
    }
    let (socket, _) = tokio::time::timeout(WAIT, tokio_tungstenite::connect_async(client))
        .await
        .expect("the handshake answers within WAIT")
        .expect("upgrade");
    socket
}

/// The class a peer that drops its connection without a close frame leaves:
/// the server's receive ends on the WebSocket library's own "reset without
/// closing handshake", which carries no `std::io::Error`.
const VANISHED_PEER_CLASS: &str = "protocol";

/// Reads the snapshot, drops the socket without a close frame, and asserts
/// the one transport line the server's failed receive leaves.
async fn a_vanished_peer_leaves_one_transport_line(
    mut socket: ClientSocket,
    capture: &LogCapture,
    session_id: Uuid,
) {
    let first = tokio::time::timeout(WAIT, socket.next())
        .await
        .expect("a snapshot within WAIT");
    assert!(
        matches!(first, Some(Ok(_))),
        "arranged: the snapshot arrived"
    );
    drop(socket);

    let transport_lines = || {
        capture
            .with_field(Level::INFO, "net_session_id", &session_id.to_string())
            .into_iter()
            .filter(|line| line.field("class").is_some())
            .collect::<Vec<_>>()
    };
    assert!(
        eventually(|| async { !transport_lines().is_empty() }).await,
        "no transport line: {:#?}",
        capture.events()
    );
    // Long enough for a second line, had the failure been logged twice.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let lines = transport_lines();
    assert_eq!(lines.len(), 1, "one line for the one failure: {lines:#?}");
    assert_eq!(lines[0].field("class"), Some(VANISHED_PEER_CLASS));
}

/// a peer that vanishes leaves one info line classed by transport.
#[tokio::test]
async fn a_socket_whose_peer_vanishes_logs_one_transport_line() {
    let app = test_app().await;
    let session_id = live_session(&app).await;
    let addr = app.serve().await;

    let capture = LogCapture::start();
    let socket = open_socket(
        addr,
        &format!("/api/net-sessions/{session_id}/live/ws"),
        None,
    )
    .await;
    a_vanished_peer_leaves_one_transport_line(socket, &capture, session_id).await;
}

/// The owner socket's receive names a vanished peer the same way.
#[tokio::test]
async fn an_owner_socket_whose_peer_vanishes_logs_one_transport_line() {
    let app = test_app().await;
    let (owner, session_id) = owned_live_session(&app).await;
    let addr = app.serve().await;

    let capture = LogCapture::start();
    let socket = open_socket(
        addr,
        &format!("/api/net-sessions/{session_id}/ws"),
        Some(&owner),
    )
    .await;
    a_vanished_peer_leaves_one_transport_line(socket, &capture, session_id).await;
}

/// A peer whose connection is reset, as a killed browser or a dropped
/// network can leave it, logs `io`: the class is read from the error.
#[tokio::test]
async fn a_socket_whose_peer_resets_logs_an_io_transport_line() {
    let app = test_app().await;
    let session_id = live_session(&app).await;
    let addr = app.serve().await;

    let capture = LogCapture::start();
    let mut socket = open_socket(
        addr,
        &format!("/api/net-sessions/{session_id}/live/ws"),
        None,
    )
    .await;
    let first = tokio::time::timeout(WAIT, socket.next())
        .await
        .expect("a snapshot within WAIT");
    assert!(
        matches!(first, Some(Ok(_))),
        "arranged: the snapshot arrived"
    );
    let tokio_tungstenite::MaybeTlsStream::Plain(tcp) = socket.get_ref() else {
        panic!("arranged: a plain TCP socket");
    };
    // A zero linger makes the drop send a reset rather than a FIN.
    tcp.set_zero_linger().expect("arranged: reset on drop");
    drop(socket);

    let transport_lines = || {
        capture
            .with_field(Level::INFO, "net_session_id", &session_id.to_string())
            .into_iter()
            .filter(|line| line.field("class").is_some())
            .collect::<Vec<_>>()
    };
    assert!(
        eventually(|| async { !transport_lines().is_empty() }).await,
        "no transport line: {:#?}",
        capture.events()
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let lines = transport_lines();
    assert_eq!(lines.len(), 1, "one line for the one failure: {lines:#?}");
    assert_eq!(lines[0].field("class"), Some("io"));
}

// A snapshot read past the first can only be failed from outside: the test
// holds an exclusive lock on the table that read needs, waits for the app's
// backend to queue behind it, and terminates that backend, so Postgres
// answers the read with `57P01`.

/// A second pool on the app's database, for the locks and the terminations.
async fn side_pool(app: &TestApp) -> PgPool {
    PgPoolOptions::new()
        .connect_with(app.database.connect_options())
        .await
        .expect("side pool")
}

/// The backend waiting on a lock `holder_pid` holds, once there is one. The pid
/// comes from the read that found it: a second read could find the wait over.
async fn a_backend_waiting_on_a_lock(side: &PgPool, holder_pid: i32) -> i32 {
    tokio::time::timeout(WAIT, async {
        loop {
            let waiting = sqlx::query_scalar::<_, i32>(
                "SELECT pid FROM pg_stat_activity
                 WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))",
            )
            .bind(holder_pid)
            .fetch_optional(side)
            .await
            .expect("read pg_stat_activity");
            if let Some(pid) = waiting {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("arranged: a backend waits on the holder's lock")
}

/// A connection of `side` that ran `lock`, holding a table against every reader, and its
/// backend's pid.
async fn hold_table(
    side: &PgPool,
    lock: &'static str,
) -> (sqlx::pool::PoolConnection<sqlx::Postgres>, i32) {
    let mut holder = side.acquire().await.expect("holder");
    let pid = backend_pid(&mut holder).await;
    sqlx::raw_sql(lock)
        .execute(&mut *holder)
        .await
        .expect("lock the table");
    (holder, pid)
}

/// Sends `read` on a connection of its own and leaves it waiting; returns that
/// backend's pid.
async fn start_read(side: &PgPool, read: &'static str) -> i32 {
    let mut reader = side.acquire().await.expect("reader");
    let pid = backend_pid(&mut reader).await;
    tokio::spawn(async move { sqlx::raw_sql(read).execute(&mut *reader).await });
    pid
}

/// Terminating a backend that waits on some other lock would fail the wrong
/// read, so an unrelated waiter is never the answer.
#[tokio::test]
async fn a_backend_waiting_on_another_lock_is_not_the_one_returned() {
    let app = test_app().await;
    let side = side_pool(&app).await;
    let (_held, holder_pid) = hold_table(
        &side,
        "BEGIN; LOCK TABLE session_events IN ACCESS EXCLUSIVE MODE",
    )
    .await;
    let (_other_held, other_holder_pid) = hold_table(
        &side,
        "BEGIN; LOCK TABLE net_session_roles IN ACCESS EXCLUSIVE MODE",
    )
    .await;
    let decoy = start_read(&side, "SELECT count(*) FROM net_session_roles").await;
    assert_eq!(
        a_backend_waiting_on_a_lock(&side, other_holder_pid).await,
        decoy,
        "arranged: the decoy is the only backend waiting"
    );

    let returned_early = tokio::time::timeout(
        Duration::from_millis(300),
        a_backend_waiting_on_a_lock(&side, holder_pid),
    )
    .await;
    assert_eq!(
        returned_early.ok(),
        None,
        "nothing waits on this holder yet"
    );

    let wanted = start_read(&side, "SELECT count(*) FROM session_events").await;
    // A second unrelated waiter, newer than the wanted one, so neither end of
    // any ordering is it.
    start_read(&side, "SELECT count(*) FROM net_session_roles").await;
    let waiters = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&side)
        .await
        .expect("count the waiters")
    };
    assert!(
        eventually(|| async { waiters().await == 3 }).await,
        "arranged: the wanted read waits between two unrelated ones"
    );
    assert_eq!(a_backend_waiting_on_a_lock(&side, holder_pid).await, wanted);
}

async fn terminate(side: &PgPool, pid: i32) {
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .execute(side)
        .await
        .expect("terminate the stalled backend");
}

async fn backend_pid(connection: &mut sqlx::PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(connection)
        .await
        .expect("backend pid")
}

async fn closes(socket: &mut ClientSocket) -> bool {
    tokio::time::timeout(WAIT, async {
        loop {
            match socket.next().await {
                None | Some(Err(_)) => return true,
                Some(Ok(message)) if message.is_close() => return true,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await
    .unwrap_or(false)
}

/// Asserts the one warn line a read terminated by Postgres leaves.
fn assert_one_terminated_read_line(capture: &LogCapture, session_id: Uuid) {
    let lines = capture.with_field(Level::WARN, "net_session_id", &session_id.to_string());
    assert_eq!(
        lines.len(),
        1,
        "one warn line for the failed read: {:#?}",
        capture.events()
    );
    assert_eq!(lines[0].field("class"), Some("server-unavailable"));
    assert_eq!(lines[0].field("sqlstate"), Some("57P01"));
}

/// The public snapshot's second read, the event log, fails after the session
/// row was read.
#[tokio::test]
async fn a_public_socket_whose_view_read_fails_logs_its_class_and_closes() {
    let app = test_app().await;
    let session_id = live_session(&app).await;
    let addr = app.serve().await;
    let side = side_pool(&app).await;
    let mut holder = side.acquire().await.expect("holder");
    let holder_pid = backend_pid(&mut holder).await;
    sqlx::raw_sql("BEGIN; LOCK TABLE session_events IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *holder)
        .await
        .expect("lock the event log");

    let capture = LogCapture::start();
    let mut socket = open_socket(
        addr,
        &format!("/api/net-sessions/{session_id}/live/ws"),
        None,
    )
    .await;
    let stalled = a_backend_waiting_on_a_lock(&side, holder_pid).await;
    terminate(&side, stalled).await;

    assert!(closes(&mut socket).await, "the socket closes");
    assert_one_terminated_read_line(&capture, session_id);
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut *holder)
        .await
        .expect("release the lock");
}

/// The owner snapshot's summary read, the event log, fails after the socket
/// re-authorized.
#[tokio::test]
async fn an_owner_socket_whose_summary_read_fails_logs_its_class_and_closes() {
    let app = test_app().await;
    let (owner, session_id) = owned_live_session(&app).await;
    let addr = app.serve().await;
    let side = side_pool(&app).await;
    let mut holder = side.acquire().await.expect("holder");
    let holder_pid = backend_pid(&mut holder).await;
    sqlx::raw_sql("BEGIN; LOCK TABLE session_events IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *holder)
        .await
        .expect("lock the event log");

    let capture = LogCapture::start();
    let mut socket = open_socket(
        addr,
        &format!("/api/net-sessions/{session_id}/ws"),
        Some(&owner),
    )
    .await;
    let stalled = a_backend_waiting_on_a_lock(&side, holder_pid).await;
    terminate(&side, stalled).await;

    assert!(closes(&mut socket).await, "the socket closes");
    assert_one_terminated_read_line(&capture, session_id);
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut *holder)
        .await
        .expect("release the lock");
}

/// The owner socket's own authorization read fails after the upgrade's
/// passed. Both read the same three tables, so the lock on the role table is
/// handed over between them: the upgrade's read queues behind it, and
/// releasing and retaking it in one statement lets exactly that read through
/// before the socket's queues in turn. The app runs on one connection whose
/// statements are already prepared, so each read takes its lock in one step.
#[tokio::test]
async fn an_owner_socket_whose_authorization_read_fails_logs_its_class_and_closes() {
    let app = TestApp::build(PgPoolOptions::new().max_connections(1), |state| state).await;
    let (owner, session_id) = owned_live_session(&app).await;
    let warmed = send(
        app.router(),
        request(
            "GET",
            &format!("/api/net-sessions/{session_id}"),
            None,
            Some(&owner),
        ),
    )
    .await;
    assert_eq!(warmed.status, 200, "arranged: the authorization reads ran");
    let addr = app.serve().await;
    let side = side_pool(&app).await;
    let mut holder = side.acquire().await.expect("holder");
    let holder_pid = backend_pid(&mut holder).await;
    sqlx::raw_sql("BEGIN; LOCK TABLE net_session_roles IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *holder)
        .await
        .expect("lock the role table");

    let capture = LogCapture::start();
    let path = format!("/api/net-sessions/{session_id}/ws");
    let upgrading = tokio::spawn(async move { open_socket(addr, &path, Some(&owner)).await });
    a_backend_waiting_on_a_lock(&side, holder_pid).await;
    sqlx::raw_sql("COMMIT; BEGIN; LOCK TABLE net_session_roles IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *holder)
        .await
        .expect("hand the lock over");
    let mut socket = upgrading.await.expect("the upgrade's own read passed");
    let stalled = a_backend_waiting_on_a_lock(&side, holder_pid).await;
    terminate(&side, stalled).await;

    assert!(closes(&mut socket).await, "the socket closes");
    assert_one_terminated_read_line(&capture, session_id);
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut *holder)
        .await
        .expect("release the lock");
}

/// a keepalive re-authorization read that fails is logged, and
/// the viewer is not evicted for it.
#[tokio::test]
async fn an_owner_socket_whose_keepalive_reads_fail_logs_them_and_stays_open() {
    let app = TestApp::build(PgPoolOptions::new(), |state| {
        state.with_ws_keepalive_interval_for_tests(Duration::from_millis(100))
    })
    .await;
    let (owner, session_id) = owned_live_session(&app).await;
    let addr = app.serve().await;
    let mut client = format!("ws://{addr}/api/net-sessions/{session_id}/ws")
        .into_client_request()
        .expect("client request");
    client.headers_mut().insert(
        header::ORIGIN,
        "http://localhost:5173".parse().expect("origin"),
    );
    client
        .headers_mut()
        .insert(header::COOKIE, owner.parse().expect("cookie"));
    let (mut socket, _) = tokio::time::timeout(WAIT, tokio_tungstenite::connect_async(client))
        .await
        .expect("the handshake answers within WAIT")
        .expect("upgrade");
    let first = tokio::time::timeout(WAIT, socket.next())
        .await
        .expect("a snapshot within WAIT");
    assert!(
        matches!(first, Some(Ok(_))),
        "arranged: the snapshot arrived"
    );

    let capture = LogCapture::start();
    app.pool.close().await;

    let warned = || {
        capture
            .with_field(Level::WARN, "class", "pool-closed")
            .into_iter()
            .filter(|line| line.field("net_session_id") == Some(session_id.to_string().as_str()))
            .count()
    };
    let mut pings = 0;
    let still_open = tokio::time::timeout(WAIT, async {
        loop {
            match socket.next().await {
                None | Some(Err(_)) => return false,
                Some(Ok(message)) if message.is_close() => return false,
                Some(Ok(message)) if message.is_ping() => {
                    pings += 1;
                    if pings == 4 {
                        return true;
                    }
                }
                Some(Ok(_)) => continue,
            }
        }
    })
    .await
    .expect("four pings within WAIT");
    assert!(
        still_open,
        "a failed re-authorization read evicted the viewer"
    );
    // Counted per tick, not against the pings: a ping sent before the pool
    // closed carries no line, and how many there were depends on the machine.
    // By now every tick runs wholly against the closed pool and fails both
    // reads at once, so each one adds two lines; a tick the runtime ran late
    // adds its two with the next. Read between ticks, the count only ever
    // grows by an even number, and by an odd one if a read goes unlogged.
    let settled = || async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        warned()
    };
    assert!(
        eventually(|| async { warned() > 0 }).await,
        "no failed read was logged"
    );
    let mut seen = settled().await;
    for tick in 1..=3 {
        assert!(
            eventually(|| async { warned() > seen }).await,
            "tick {tick} logged nothing"
        );
        let now = settled().await;
        assert_eq!(
            (now - seen) % 2,
            0,
            "tick {tick} logged {} lines, not both of its reads",
            now - seen
        );
        seen = now;
    }
    assert_no_closed_pool_text(&capture);
}
