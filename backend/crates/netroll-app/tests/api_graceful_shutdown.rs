// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Graceful shutdown against a real bound server and the real binary: sockets
//! close with 1001, an in-flight write commits, delivery attempts settle, the
//! drain is bounded, and both stop signals end the process with status 0.

mod support;

use std::net::SocketAddr;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::http::{StatusCode, header};
use futures_util::StreamExt;
use netroll_app::delivery::MAX_CONCURRENT_DELIVERIES;
use netroll_app::delivery_sweeper::{
    DELIVERY_JOB_RETENTION_MILLIS, DELIVERY_LEASE_MILLIS, run_delivery_sweep_tick,
};
use netroll_app::presence_monitor::run_presence_monitor_tick;
use netroll_app::shutdown::{self, GOING_AWAY_REASON};
use netroll_app::ws::hub::HubMessage;
use netroll_domain::egress::{Egress, EgressError, EgressRequest, EgressResponse};
use netroll_domain::ports::BoxFuture;
use netroll_domain::ports::delivery::TerminalState;
use netroll_domain::ports::live::CloseOutcome;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::accounts::{account_id, sign_in_consent_callsign};
use support::app::{TestApp, test_app_configured};
use support::clock::{FakeClock, wall_now_millis};
use support::http::send_json;
use support::security_headers::assert_security_headers;
use support::staff::staff_every_recipient;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use uuid::Uuid;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The close code a shutting-down server sends (RFC 6455 "Going Away").
const GOING_AWAY: u16 = 1001;

/// A drain budget for in-process tests: far above `WAIT`, so a drain that only
/// ends at its deadline fails `serve_returns` instead of passing five seconds late.
const TEST_DRAIN: Duration = Duration::from_secs(30);

/// Every bounded wait in this file: a hang fails the test instead of the suite.
const WAIT: Duration = Duration::from_secs(5);

const DISCORD_URL: &str = "https://discord.com/api/webhooks/1234567890/tok-abc";

// --- A gate a test can close and open --------------------------------------

/// Open by default. A held send parks until the gate opens again, and opening it
/// wakes every parked send (a `watch`, so no wake-up is lost to a race).
struct Gate {
    open: watch::Sender<bool>,
    entered: AtomicUsize,
}

impl Gate {
    fn new() -> Self {
        Self {
            open: watch::Sender::new(true),
            entered: AtomicUsize::new(0),
        }
    }
    fn hold(&self) {
        self.open.send_replace(false);
    }
    fn release(&self) {
        self.open.send_replace(true);
    }
    fn entered(&self) -> usize {
        self.entered.load(Ordering::SeqCst)
    }
    async fn pass(&self) {
        let mut open = self.open.subscribe();
        if !*open.borrow_and_update() {
            self.entered.fetch_add(1, Ordering::SeqCst);
            open.wait_for(|is_open| *is_open)
                .await
                .expect("the gate outlives every send");
        }
    }
}

// --- Fakes -----------------------------------------------------------------

/// Answers every send 200, after passing the gate.
struct GatedEgress {
    gate: Gate,
    sent: AtomicUsize,
}

impl Egress for GatedEgress {
    fn send<'a>(
        &'a self,
        _req: EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, EgressError>> {
        Box::pin(async move {
            self.gate.pass().await;
            self.sent.fetch_add(1, Ordering::SeqCst);
            Ok(EgressResponse {
                status: 200,
                body: Vec::new(),
            })
        })
    }
}

// --- Harness ---------------------------------------------------------------

/// [`TestApp`] with the egress a test can hold.
struct ShutdownApp {
    app: TestApp,
    egress: Arc<GatedEgress>,
}

impl Deref for ShutdownApp {
    type Target = TestApp;

    fn deref(&self) -> &TestApp {
        &self.app
    }
}

impl DerefMut for ShutdownApp {
    fn deref_mut(&mut self) -> &mut TestApp {
        &mut self.app
    }
}

impl TestApp {
    /// Binds a real server through the production drain, on this app's own
    /// state, so cancelling `state.runtime.shutdown` stops exactly this server.
    async fn serve(&self, drain: Duration) -> (SocketAddr, JoinHandle<std::io::Result<()>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(shutdown::serve(
            listener,
            self.router(),
            self.state.runtime.shutdown.clone(),
            drain,
        ));
        (addr, server)
    }

    /// Binds a server with NO graceful shutdown, for a state whose shutdown has
    /// already started: the only way to complete an upgrade after the signal.
    async fn serve_without_drain(&self) -> SocketAddr {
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

async fn test_app() -> ShutdownApp {
    let egress = Arc::new(GatedEgress {
        gate: Gate::new(),
        sent: AtomicUsize::new(0),
    });
    let app = test_app_configured(|state| state.with_egress(egress.clone())).await;
    ShutdownApp { app, egress }
}

async fn within<T>(limit: Duration, what: &str, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(limit, future)
        .await
        .unwrap_or_else(|_| panic!("{what} within {limit:?}"))
}

/// Awaits the server task and asserts it returned `Ok` within `limit`.
async fn serve_returns(server: JoinHandle<std::io::Result<()>>, limit: Duration) {
    within(limit, "serve returns", server)
        .await
        .expect("the serve task did not panic")
        .expect("serve returns Ok");
}

/// One owner (W1AW) and one live session on a net with `delivery` as its
/// delivery config, or none. Returns the owner's cookie and the session id.
async fn owner_and_live_session(app: &TestApp, delivery: Option<Value>) -> (String, Uuid) {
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
    if let Some(config) = delivery {
        staff_every_recipient(&app.pool, &definition_id, &config).await;
        let (status, _) = send_json(
            app.router(),
            "PUT",
            &format!("/api/net-definitions/{definition_id}/delivery-config"),
            Some(config),
            Some(&owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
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

fn discord_only() -> Option<Value> {
    Some(json!({ "emails": [], "webhookUrl": null, "discordWebhookUrl": DISCORD_URL }))
}

fn discord_and_one_email() -> Option<Value> {
    Some(json!({
        "emails": ["log@example.com"],
        "webhookUrl": null,
        "discordWebhookUrl": DISCORD_URL
    }))
}

async fn connect(addr: SocketAddr, path: &str, cookie: Option<&str>) -> WsStream {
    let mut request = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("client request");
    if let Some(cookie) = cookie {
        request
            .headers_mut()
            .insert(header::COOKIE, cookie.parse().expect("cookie header"));
    }
    let (stream, _response) = within(WAIT, "the upgrade completes", async {
        tokio_tungstenite::connect_async(request).await
    })
    .await
    .expect("the socket upgrades");
    stream
}

fn owner_path(session_id: Uuid) -> String {
    format!("/api/net-sessions/{session_id}/ws")
}

fn public_path(session_id: Uuid) -> String {
    format!("/api/net-sessions/{session_id}/live/ws")
}

/// The first frame other than a ping or pong.
async fn first_frame(ws: &mut WsStream) -> Message {
    loop {
        match within(WAIT, "a frame arrives", ws.next()).await {
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(message)) => return message,
            other => panic!("expected a frame, got {other:?}"),
        }
    }
}

/// Reads past data frames to the close frame, returning its code and reason.
async fn close_frame(ws: &mut WsStream) -> (u16, String) {
    loop {
        match within(WAIT, "a close frame arrives", ws.next()).await {
            Some(Ok(Message::Close(Some(frame)))) => {
                return (u16::from(frame.code), frame.reason.to_string());
            }
            Some(Ok(Message::Close(None))) => panic!("a close frame with no code"),
            Some(Ok(_)) => continue,
            other => panic!("expected a close frame, got {other:?}"),
        }
    }
}

/// A transaction holding the session row, so a write through
/// `guard_live_in_tx` blocks inside its own transaction until this commits.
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
) -> JoinHandle<Result<u16, reqwest::Error>> {
    let url = format!("http://{addr}/api/net-sessions/{session_id}/check-ins");
    let cookie = cookie.to_owned();
    let body = json!({ "callsign": callsign }).to_string();
    tokio::spawn(async move {
        let response = reqwest::Client::new()
            .post(url)
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await?;
        Ok(response.status().as_u16())
    })
}

/// Waits until a backend of this test's own database is waiting on a lock:
/// the held write (or read) has reached Postgres and is blocked there.
async fn blocked_on_a_lock(pool: &PgPool) {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
              WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("a statement blocks on the held lock within {WAIT:?}");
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

/// Polls `check` until it holds or the bounded wait elapses.
async fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{what} within {WAIT:?}");
}

/// Each leg's state and whether it carries a claim, read off the table.
async fn legs_of(pool: &PgPool, session_id: Uuid) -> Vec<(String, bool, i32)> {
    sqlx::query_as::<_, (String, bool, i32)>(
        "SELECT state, claimed_until IS NOT NULL, attempts
           FROM net_delivery_jobs WHERE session_id = $1 ORDER BY destination, target",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await
    .expect("read legs")
}

/// Releases the egress gate after `after`, from its own task.
fn release_later(app: &ShutdownApp, after: Duration) -> JoinHandle<()> {
    let egress = app.egress.clone();
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        egress.gate.release();
    })
}

// --- The three together ----------------------------------------------------

#[tokio::test]
async fn shutdown_closes_the_owner_socket_with_1001_commits_the_in_flight_check_in_and_returns() {
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, None).await;
    let (addr, server) = app.serve(TEST_DRAIN).await;

    let mut ws = connect(addr, &owner_path(session_id), Some(&owner)).await;
    let snapshot = first_frame(&mut ws).await;
    assert!(matches!(snapshot, Message::Text(_)), "the snapshot first");

    let held = hold_session_row(&app.pool, session_id).await;
    let post = post_check_in(addr, session_id, &owner, "N1CCK");
    blocked_on_a_lock(&app.pool).await;
    assert!(
        !post.is_finished(),
        "the check-in is in flight, blocked on the row"
    );

    app.state.runtime.shutdown.cancel();
    let (code, reason) = close_frame(&mut ws).await;
    assert_eq!(code, GOING_AWAY);
    assert_eq!(reason, GOING_AWAY_REASON);

    held.commit().await.expect("release the row");
    let status = within(WAIT, "the in-flight check-in answers", post)
        .await
        .expect("the request task did not panic")
        .expect("the in-flight request is answered, not cut");
    assert_eq!(status, 201);
    assert_eq!(check_ins_added(&app.pool, session_id).await, 1);

    serve_returns(server, WAIT).await;
}

/// The request deadline already dropped this check-in's handler, so only the
/// tracker keeps the drain waiting for its publish.
#[tokio::test]
async fn a_publish_whose_request_timed_out_settles_before_serve_returns() {
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, None).await;
    let (_addr, server) = app.serve(TEST_DRAIN).await;
    let mut published = app.state.live.hub.subscribe(session_id);
    // The check-in must commit before its deadline, or it rolls back and there
    // is nothing to publish: two seconds leaves a loaded machine room.
    let slow = netroll_app::http::api_router(
        app.state
            .clone()
            .with_request_timeout_for_tests(Duration::from_secs(2))
            .with_commit_publish_delay_for_tests(Duration::from_millis(3500)),
    );

    let (status, _) = send_json(
        slow,
        "POST",
        &format!("/api/net-sessions/{session_id}/check-ins"),
        Some(json!({ "callsign": "K1ABC" })),
        Some(&owner),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "arranged: cut off before its publish"
    );
    assert_eq!(
        check_ins_added(&app.pool, session_id).await,
        1,
        "arranged: the check-in committed"
    );
    assert!(
        published.try_recv().is_err(),
        "arranged: nothing is published yet"
    );

    app.state.runtime.shutdown.cancel();
    serve_returns(server, WAIT).await;

    assert!(
        matches!(published.try_recv(), Ok(HubMessage::Event(live)) if live.event.body.kind() == "checkin.added"),
        "the drain waited for the publish"
    );
}

// --- Sockets ---------------------------------------------------------------

#[tokio::test]
async fn shutdown_closes_a_public_socket_with_1001_and_returns() {
    let app = test_app().await;
    let (_owner, session_id) = owner_and_live_session(&app, None).await;
    let (addr, server) = app.serve(TEST_DRAIN).await;

    let mut ws = connect(addr, &public_path(session_id), None).await;
    assert!(matches!(first_frame(&mut ws).await, Message::Text(_)));

    app.state.runtime.shutdown.cancel();
    let (code, reason) = close_frame(&mut ws).await;
    assert_eq!(code, GOING_AWAY);
    assert_eq!(reason, GOING_AWAY_REASON);
    serve_returns(server, WAIT).await;
}

#[tokio::test]
async fn an_owner_socket_closed_by_shutdown_has_run_its_cleanup_before_serve_returns() {
    // The drain waits for the socket task, not only its close frame: by the
    // time serve returns, the lock is free, the release is broadcast and the
    // active NCS's presence is cleared, with no further waiting.
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, None).await;
    let (status, body) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/check-ins"),
        Some(json!({ "callsign": "N1CCK" })),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let check_in_id = Uuid::parse_str(
        body["roster"]
            .as_array()
            .expect("roster")
            .iter()
            .find(|e| e["callsign"] == "N1CCK")
            .expect("the added row")["checkInId"]
            .as_str()
            .expect("checkInId"),
    )
    .expect("uuid");
    let owner_id = account_id(&app.pool, "w1aw").await;

    let (addr, server) = app.serve(TEST_DRAIN).await;
    let mut ws = connect(addr, &owner_path(session_id), Some(&owner)).await;
    assert!(matches!(first_frame(&mut ws).await, Message::Text(_)));
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/check-ins/{check_in_id}/lock"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        app.state
            .live
            .session_presence
            .last_seen(session_id, owner_id)
            .is_some(),
        "the active NCS's socket registered a heartbeat"
    );
    let mut hub = app.state.live.hub.subscribe(session_id);

    app.state.runtime.shutdown.cancel();
    serve_returns(server, WAIT).await;

    assert_eq!(
        app.state
            .live
            .session_locks
            .holder(session_id, check_in_id, wall_now_millis()),
        None,
        "the lock is released by the time serve returns"
    );
    let mut released = false;
    while let Ok(message) = hub.try_recv() {
        if let HubMessage::Lock(delta) = message
            && delta.check_in_id == check_in_id
            && delta.holder_callsign.is_none()
        {
            released = true;
        }
    }
    assert!(released, "a holder-null lock delta was broadcast");
    assert_eq!(
        app.state
            .live
            .session_presence
            .last_seen(session_id, owner_id),
        None,
        "the presence is cleared"
    );
}

#[tokio::test]
async fn a_socket_whose_upgrade_completes_after_shutdown_started_is_closed_with_1001_unserved() {
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, None).await;
    let addr = app.serve_without_drain().await;
    app.state.runtime.shutdown.cancel();

    for (path, cookie) in [
        (owner_path(session_id), Some(owner.as_str())),
        (public_path(session_id), None),
    ] {
        let mut ws = connect(addr, &path, cookie).await;
        match first_frame(&mut ws).await {
            Message::Close(Some(frame)) => {
                assert_eq!(u16::from(frame.code), GOING_AWAY, "{path}");
                assert_eq!(frame.reason.to_string(), GOING_AWAY_REASON, "{path}");
            }
            other => panic!("{path}: expected a 1001 close before any frame, got {other:?}"),
        }
    }
    assert_eq!(
        app.state
            .live
            .session_presence
            .last_seen(session_id, account_id(&app.pool, "w1aw").await),
        None,
        "a socket that was never served leaves no presence"
    );
}

#[tokio::test]
async fn the_drain_waits_for_a_public_socket_task_that_is_busy_when_shutdown_starts() {
    // The upgrade has completed, so axum no longer counts the connection; only
    // the tracker can make the drain wait for a task still in its first read.
    let app = test_app().await;
    let (_owner, session_id) = owner_and_live_session(&app, None).await;
    let (addr, server) = app.serve(TEST_DRAIN).await;

    let mut table = app.pool.begin().await.expect("begin");
    sqlx::query("LOCK TABLE net_sessions IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *table)
        .await
        .expect("lock the table");
    let mut ws = connect(addr, &public_path(session_id), None).await;
    blocked_on_a_lock(&app.pool).await;

    app.state.runtime.shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !server.is_finished(),
        "the drain waits for the socket task, which has not closed yet"
    );
    table.commit().await.expect("release the table");
    let (code, reason) = close_frame(&mut ws).await;
    assert_eq!(code, GOING_AWAY);
    assert_eq!(reason, GOING_AWAY_REASON);
    serve_returns(server, WAIT).await;
}

#[tokio::test]
async fn the_drain_waits_for_an_owner_socket_task_that_is_busy_when_shutdown_starts() {
    // The owner task's keepalive re-check reads `accounts`; holding that table
    // parks the task inside its select arm, where it cannot see the token yet.
    // No close-frame assertion here: this client leaves keepalive pings unread,
    // and a pong written to a socket the server has already dropped resets the
    // connection, which can discard the close frame before it is read.
    let mut app = test_app().await;
    app.state.live.ws_keepalive_interval = Duration::from_millis(50);
    let (owner, session_id) = owner_and_live_session(&app, None).await;
    let (addr, server) = app.serve(TEST_DRAIN).await;
    let mut ws = connect(addr, &owner_path(session_id), Some(&owner)).await;
    assert!(matches!(first_frame(&mut ws).await, Message::Text(_)));

    let mut table = app.pool.begin().await.expect("begin");
    sqlx::query("LOCK TABLE accounts IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *table)
        .await
        .expect("lock the table");
    blocked_on_a_lock(&app.pool).await;

    app.state.runtime.shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !server.is_finished(),
        "the drain waits for the socket task, which has not closed yet"
    );
    table.commit().await.expect("release the table");
    serve_returns(server, WAIT).await;
}

// --- Requests and the bound ------------------------------------------------

#[tokio::test]
async fn no_connection_is_accepted_once_shutdown_starts() {
    // A request held in flight keeps the drain running, so a refusal here is
    // the closed listener, not a process that has already gone.
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, None).await;
    let (addr, server) = app.serve(TEST_DRAIN).await;
    let held = hold_session_row(&app.pool, session_id).await;
    let post = post_check_in(addr, session_id, &owner, "N1CCK");
    blocked_on_a_lock(&app.pool).await;
    assert!(!post.is_finished(), "a request is in flight");

    app.state.runtime.shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!server.is_finished(), "the drain is still running");
    let late = within(
        WAIT,
        "the late request resolves",
        reqwest::Client::new()
            .get(format!("http://{addr}/healthz"))
            .send(),
    )
    .await;
    assert!(late.is_err(), "a connection after the signal is refused");

    held.commit().await.expect("release the row");
    serve_returns(server, WAIT).await;
}

#[tokio::test]
async fn the_drain_returns_within_its_budget_when_a_request_never_finishes() {
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, None).await;
    let drain = Duration::from_millis(600);
    let (addr, server) = app.serve(drain).await;
    let _held = hold_session_row(&app.pool, session_id).await;
    let post = post_check_in(addr, session_id, &owner, "N1CCK");
    blocked_on_a_lock(&app.pool).await;
    assert!(
        !post.is_finished(),
        "a request is in flight and never finishes"
    );

    let started = Instant::now();
    app.state.runtime.shutdown.cancel();
    serve_returns(server, drain + Duration::from_secs(2)).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= drain,
        "the drain waited for the in-flight request until its budget ({elapsed:?})"
    );
    assert!(
        elapsed < drain + Duration::from_millis(500),
        "the drain stopped at its budget ({elapsed:?})"
    );
}

#[tokio::test]
async fn the_drain_budget_runs_from_the_signal_not_from_the_start_of_serving() {
    // Serving for longer than the budget before the signal must not shorten
    // the drain: a held request still gets the whole budget.
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, None).await;
    let drain = Duration::from_millis(600);
    let (addr, server) = app.serve(drain).await;
    tokio::time::sleep(drain + Duration::from_millis(200)).await;
    let held = hold_session_row(&app.pool, session_id).await;
    let post = post_check_in(addr, session_id, &owner, "N1CCK");
    blocked_on_a_lock(&app.pool).await;

    app.state.runtime.shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !server.is_finished(),
        "the drain is inside its budget, measured from the signal"
    );
    held.commit().await.expect("release the row");
    serve_returns(server, WAIT).await;
    let status = within(WAIT, "the request answers", post)
        .await
        .expect("no panic")
        .expect("answered");
    assert_eq!(status, 201);
}

// --- Delivery in flight ----------------------------------------------------

#[tokio::test]
async fn a_close_handlers_discord_post_in_flight_at_shutdown_settles_before_serve_returns() {
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, discord_only()).await;
    let (_addr, server) = app.serve(TEST_DRAIN).await;
    app.egress.gate.hold();

    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/close"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    eventually("the Discord POST is in flight", || {
        app.egress.gate.entered() == 1
    })
    .await;

    app.state.runtime.shutdown.cancel();
    let release = release_later(&app, Duration::from_millis(500));
    serve_returns(server, WAIT).await;
    assert_eq!(
        legs_of(&app.pool, session_id).await,
        vec![("succeeded".to_owned(), false, 1)],
        "the POST finished and settled its leg before serve returned"
    );
    release.await.expect("release task");
}

#[tokio::test]
async fn a_presence_monitor_auto_close_delivery_in_flight_at_shutdown_settles_before_serve_returns()
{
    let app = test_app().await;
    let (_owner, session_id) = owner_and_live_session(&app, discord_only()).await;
    let (_addr, server) = app.serve(TEST_DRAIN).await;
    app.egress.gate.hold();

    // No presence at all: the first tick stalls the net, the second (past the
    // auto-close window) closes it and spawns its delivery. The close lands at
    // the real now, because the spawned delivery claims on the real clock and a
    // leg planned in the future is not due yet.
    let closing_tick = wall_now_millis();
    for now in [closing_tick - 1_000_000, closing_tick] {
        run_presence_monitor_tick(
            app.state.live.net_sessions.as_ref(),
            &app.state.commit_publisher(),
            &app.state.live.session_presence,
            now,
            90_000,
            900_000,
            &app.state.delivery_service(),
        )
        .await
        .expect("monitor tick");
    }
    eventually("the Discord POST is in flight", || {
        app.egress.gate.entered() == 1
    })
    .await;

    app.state.runtime.shutdown.cancel();
    let release = release_later(&app, Duration::from_millis(500));
    serve_returns(server, WAIT).await;
    assert_eq!(
        legs_of(&app.pool, session_id).await,
        vec![("succeeded".to_owned(), false, 1)],
        "the auto-close's POST settled before serve returned"
    );
    release.await.expect("release task");
}

#[tokio::test]
async fn a_sweeper_delivery_in_flight_at_shutdown_settles_before_serve_returns() {
    let app = test_app().await;
    let (_owner, session_id) = owner_and_live_session(&app, discord_only()).await;
    let closed_at = wall_now_millis();
    let outcome = app
        .state
        .live
        .net_sessions
        .close(session_id, closed_at, None)
        .await
        .expect("close");
    assert!(matches!(outcome, CloseOutcome::Closed(_)));
    let (_addr, server) = app.serve(TEST_DRAIN).await;
    app.egress.gate.hold();

    let jobs = app.state.delivery.delivery_jobs.clone();
    let delivery = app.state.delivery_service();
    let tick =
        tokio::spawn(
            async move { run_delivery_sweep_tick(jobs.as_ref(), &delivery, closed_at).await },
        );
    eventually("the Discord POST is in flight", || {
        app.egress.gate.entered() == 1
    })
    .await;

    app.state.runtime.shutdown.cancel();
    let release = release_later(&app, Duration::from_millis(500));
    serve_returns(server, WAIT).await;
    assert_eq!(
        legs_of(&app.pool, session_id).await,
        vec![("succeeded".to_owned(), false, 1)],
        "the sweeper's POST settled before serve returned"
    );
    release.await.expect("release task");
    let counts = within(WAIT, "the tick finishes", tick)
        .await
        .expect("no panic")
        .expect("tick");
    assert_eq!(counts.settled.succeeded, 1);
}

#[tokio::test]
async fn the_drain_returns_within_its_budget_when_a_delivery_never_finishes() {
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, discord_only()).await;
    let drain = Duration::from_millis(600);
    let (_addr, server) = app.serve(drain).await;
    app.egress.gate.hold();
    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/close"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    eventually("the Discord POST is in flight", || {
        app.egress.gate.entered() == 1
    })
    .await;

    let started = Instant::now();
    app.state.runtime.shutdown.cancel();
    serve_returns(server, drain + Duration::from_secs(2)).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= drain,
        "the drain waited for the held delivery until its budget ({elapsed:?})"
    );
    assert!(
        elapsed < drain + Duration::from_millis(500),
        "the drain stopped at its budget ({elapsed:?})"
    );
    assert_eq!(
        legs_of(&app.pool, session_id).await,
        vec![("pending".to_owned(), true, 1)],
        "the cut attempt keeps its claim, for the next boot's recovery to settle"
    );
    app.egress.gate.release();
}

#[tokio::test]
async fn a_close_delivery_still_waiting_for_a_permit_at_shutdown_never_claims() {
    let app = test_app().await;
    let (_owner, session_id) = owner_and_live_session(&app, discord_only()).await;
    let outcome = app
        .state
        .live
        .net_sessions
        .close(session_id, wall_now_millis(), None)
        .await
        .expect("close");
    assert!(matches!(outcome, CloseOutcome::Closed(_)));

    let every_permit = app
        .state
        .delivery
        .delivery_concurrency
        .clone()
        .acquire_many_owned(MAX_CONCURRENT_DELIVERIES as u32)
        .await
        .expect("take every permit");
    let delivery = app
        .state
        .delivery_service()
        .spawn_for_closed_session(session_id);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!delivery.is_finished(), "the delivery waits for a permit");

    app.state.runtime.shutdown.cancel();
    within(
        WAIT,
        "the waiting delivery returns with no permit free",
        delivery,
    )
    .await
    .expect("no panic");
    drop(every_permit);
    assert_eq!(
        legs_of(&app.pool, session_id).await,
        vec![("pending".to_owned(), false, 0)],
        "the leg stays unclaimed, owed to the next process"
    );
    assert_eq!(
        app.egress.sent.load(Ordering::SeqCst),
        0,
        "nothing was posted"
    );
}

#[tokio::test]
async fn a_close_handlers_delivery_waits_for_one_of_the_servers_permits() {
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(&app, discord_only()).await;
    let every_permit = app
        .state
        .delivery
        .delivery_concurrency
        .clone()
        .acquire_many_owned(MAX_CONCURRENT_DELIVERIES as u32)
        .await
        .expect("take every permit");

    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/close"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        app.egress.sent.load(Ordering::SeqCst),
        0,
        "nothing is posted while other deliveries hold every permit"
    );

    drop(every_permit);
    eventually("the freed permit lets the delivery run", || {
        app.egress.sent.load(Ordering::SeqCst) == 1
    })
    .await;
}

#[tokio::test]
async fn a_close_handlers_delivery_leases_its_leg_on_the_states_clock() {
    let mut app = test_app().await;
    let now = wall_now_millis() + 60_000;
    app.state.runtime.clock = Arc::new(FakeClock::new(now));
    let (owner, session_id) = owner_and_live_session(&app, discord_only()).await;
    app.egress.gate.hold();

    let (status, _) = send_json(
        app.router(),
        "POST",
        &format!("/api/net-sessions/{session_id}/close"),
        None,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    eventually("the Discord POST is in flight", || {
        app.egress.gate.entered() == 1
    })
    .await;

    let leased_until: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM claimed_until) * 1000)::bigint
           FROM net_delivery_jobs WHERE session_id = $1",
    )
    .bind(session_id)
    .fetch_one(&app.pool)
    .await
    .expect("read the lease");
    assert_eq!(leased_until as u64, now + DELIVERY_LEASE_MILLIS);
    app.egress.gate.release();
}

#[tokio::test]
async fn a_permit_freed_in_the_same_instant_as_the_shutdown_is_never_used_to_claim() {
    // Both wake-ups land before the waiting task runs again. Sixteen waiters,
    // because a race that picks either ready branch at random claims with one
    // waiter only half the time.
    let app = test_app().await;
    let (_owner, session_id) = owner_and_live_session(&app, discord_only()).await;
    let outcome = app
        .state
        .live
        .net_sessions
        .close(session_id, wall_now_millis(), None)
        .await
        .expect("close");
    assert!(matches!(outcome, CloseOutcome::Closed(_)));

    let every_permit = app
        .state
        .delivery
        .delivery_concurrency
        .clone()
        .acquire_many_owned(MAX_CONCURRENT_DELIVERIES as u32)
        .await
        .expect("take every permit");
    let waiters: Vec<_> = (0..16)
        .map(|_| {
            app.state
                .delivery_service()
                .spawn_for_closed_session(session_id)
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        waiters.iter().all(|waiter| !waiter.is_finished()),
        "every delivery waits for a permit"
    );

    app.state.runtime.shutdown.cancel();
    drop(every_permit);
    for waiter in waiters {
        within(WAIT, "a waiting delivery returns", waiter)
            .await
            .expect("no panic");
    }
    assert_eq!(
        legs_of(&app.pool, session_id).await,
        vec![("pending".to_owned(), false, 0)],
        "the leg stays unclaimed, owed to the next process"
    );
    assert_eq!(
        app.egress.sent.load(Ordering::SeqCst),
        0,
        "nothing was posted"
    );
}

#[tokio::test]
async fn the_sweeper_claims_nothing_once_shutdown_starts() {
    let app = test_app().await;
    let (_owner, session_id) = owner_and_live_session(&app, discord_only()).await;
    let closed_at = wall_now_millis();
    let outcome = app
        .state
        .live
        .net_sessions
        .close(session_id, closed_at, None)
        .await
        .expect("close");
    assert!(matches!(outcome, CloseOutcome::Closed(_)));

    app.state.runtime.shutdown.cancel();
    let counts = run_delivery_sweep_tick(
        app.state.delivery.delivery_jobs.as_ref(),
        &app.state.delivery_service(),
        closed_at,
    )
    .await
    .expect("tick");
    assert_eq!(counts.claimed, 0);
    assert_eq!(
        legs_of(&app.pool, session_id).await,
        vec![("pending".to_owned(), false, 0)],
        "the leg stays unclaimed, owed to the next process"
    );
    assert_eq!(
        app.egress.sent.load(Ordering::SeqCst),
        0,
        "nothing was posted"
    );
}

#[tokio::test]
async fn a_sweep_tick_after_shutdown_starts_still_recovers_and_prunes_but_claims_nothing() {
    // Recovery and the prune put no attempt in flight, so the drain has no
    // reason to stop them: one leg here is an interrupted attempt whose lease
    // has lapsed, the other a settled row past retention.
    let app = test_app().await;
    let (_owner, session_id) = owner_and_live_session(&app, discord_and_one_email()).await;
    let closed_at = wall_now_millis();
    let outcome = app
        .state
        .live
        .net_sessions
        .close(session_id, closed_at, None)
        .await
        .expect("close");
    assert!(matches!(outcome, CloseOutcome::Closed(_)));
    let claimed = app
        .state
        .delivery
        .delivery_jobs
        .claim_session(session_id, closed_at, DELIVERY_LEASE_MILLIS)
        .await
        .expect("claim");
    let email = claimed
        .iter()
        .find(|leg| leg.destination == "email")
        .expect("an email leg");
    let settled = app
        .state
        .delivery
        .delivery_jobs
        .mark_terminal(
            email.id,
            TerminalState::Succeeded,
            closed_at,
            email.lease_until_millis,
        )
        .await
        .expect("settle the email leg");
    assert_eq!(settled, 1);
    assert_eq!(
        legs_of(&app.pool, session_id).await,
        vec![
            ("pending".to_owned(), true, 1),
            ("succeeded".to_owned(), false, 1)
        ],
        "arranged: a Discord leg under a claim and a settled email leg"
    );

    app.state.runtime.shutdown.cancel();
    // Retention is far longer than a lease, so one instant is past both.
    let past_lease_and_retention = closed_at + DELIVERY_JOB_RETENTION_MILLIS + 1;
    let counts = run_delivery_sweep_tick(
        app.state.delivery.delivery_jobs.as_ref(),
        &app.state.delivery_service(),
        past_lease_and_retention,
    )
    .await
    .expect("tick");

    assert_eq!(counts.recovered.released, 1, "the lapsed claim is released");
    assert_eq!(counts.pruned, 1, "the settled row past retention is pruned");
    assert_eq!(
        counts.claimed, 0,
        "the released leg is due and still not claimed"
    );
    assert_eq!(
        legs_of(&app.pool, session_id).await,
        vec![("pending".to_owned(), false, 1)],
        "the Discord leg is owed and unclaimed; the email row is gone"
    );
    assert_eq!(
        app.egress.sent.load(Ordering::SeqCst),
        0,
        "nothing was posted"
    );
}

// --- The real binary -------------------------------------------------------

/// The child server, killed on drop so a failed assertion leaks no process.
struct Child {
    process: tokio::process::Child,
    port: u16,
    _scratch: Scratch,
}

/// A temp directory of one child's own, holding a minimal SPA shell.
struct Scratch {
    root: std::path::PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.root)
            && !std::thread::panicking()
        {
            panic!("remove {}: {error}", self.root.display());
        }
    }
}

fn scratch_dirs() -> Scratch {
    let root = std::env::temp_dir().join(format!("netroll-shutdown-{}", Uuid::now_v7()));
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).expect("dist dir");
    std::fs::write(dist.join("index.html"), "<!doctype html>").expect("index.html");
    Scratch { root }
}

#[test]
fn a_scratch_directory_is_removed_when_its_guard_drops() {
    let scratch = scratch_dirs();
    let root = scratch.root.clone();
    // The child creates its avatar directory under the root as it boots, so the
    // drop has to remove what the guard did not create itself.
    let avatars = root.join("avatars");
    std::fs::create_dir_all(&avatars).expect("avatars dir");
    std::fs::write(avatars.join("uploaded.webp"), b"avatar").expect("a child's file");
    assert!(
        root.join("dist").join("index.html").is_file(),
        "arranged: the directory exists while the guard lives"
    );
    drop(scratch);
    assert!(
        !root.exists(),
        "the guard's drop removes {}",
        root.display()
    );
}

/// A port nothing is bound to right now; the binary refuses port 0.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr").port()
}

fn spawn_binary(
    database_url: &str,
    port: u16,
    extra_env: &[(&str, &str)],
) -> (tokio::process::Child, Scratch) {
    let scratch = scratch_dirs();
    let dist = scratch.root.join("dist");
    let avatars = scratch.root.join("avatars");
    let process = tokio::process::Command::new(
        support::postgres::server_binary().expect("cargo names the server binary to its own tests"),
    )
    .env_clear()
    .envs(support::postgres::coverage_environment())
    .env("DATABASE_URL", database_url)
    .env("PORT", port.to_string())
    .env("STATIC_DIR", dist)
    .env("AVATAR_DIR", avatars)
    .env("PUBLIC_BASE_URL", format!("http://localhost:{port}"))
    .env("SMTP_HOST", "localhost")
    .env("SMTP_PORT", "1025")
    .env("MAIL_FROM", "no-reply@netroll.invalid")
    .envs(extra_env.iter().copied())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true)
    .spawn()
    .expect("spawn the server binary");
    (process, scratch)
}

/// Waits for `/healthz` to answer `ok`; `false` when the child exited first.
async fn healthy(child: &mut tokio::process::Child, port: u16) -> bool {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if child.try_wait().expect("poll the child").is_some() {
            return false;
        }
        if let Ok(response) = reqwest::get(format!("http://127.0.0.1:{port}/healthz")).await
            && let Ok(text) = response.text().await
            && let Ok(body) = serde_json::from_str::<Value>(&text)
            && body["status"] == "ok"
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the binary never answered /healthz ok");
}

/// Boots the binary on a free port with `extra_env` added to its environment,
/// retrying once if the port was taken between choosing it and the child
/// binding it.
async fn boot(database: &support::postgres::TestDatabase, extra_env: &[(&str, &str)]) -> Child {
    for _ in 0..2 {
        let port = free_port();
        let (mut process, scratch) = spawn_binary(&database.url(), port, extra_env);
        if healthy(&mut process, port).await {
            return Child {
                process,
                port,
                _scratch: scratch,
            };
        }
    }
    panic!("the binary exited before it was healthy, twice");
}

async fn signal_ends_the_binary_with_status_0(signal: &str) {
    let app = test_app().await;
    // Written through this process's router into the database the child serves.
    let (_owner, session_id) = owner_and_live_session(&app, None).await;
    let mut child = boot(&app.database, &[]).await;
    let pid = child.process.id().expect("the child is running");
    let child_addr = SocketAddr::from(([127, 0, 0, 1], child.port));
    let mut ws = connect(child_addr, &public_path(session_id), None).await;
    assert!(matches!(first_frame(&mut ws).await, Message::Text(_)));

    let sent = std::process::Command::new("/usr/bin/kill")
        .arg(format!("-{signal}"))
        .arg(pid.to_string())
        .status()
        .expect("run kill");
    assert!(sent.success(), "kill -{signal} delivered");

    let status = within(
        shutdown::DRAIN / 2,
        "the binary exits well inside the drain budget",
        child.process.wait(),
    )
    .await
    .expect("wait for the child");
    assert_eq!(
        status.code(),
        Some(0),
        "SIG{signal} ends the binary with status 0, not by the signal ({status:?})"
    );
    // Read after the exit, so a binary that dies of the signal is still red on
    // its status above; the frame was written before the process went.
    let (code, reason) = close_frame(&mut ws).await;
    assert_eq!(
        code, GOING_AWAY,
        "the binary's own token reaches its sockets"
    );
    assert_eq!(reason, GOING_AWAY_REASON);
    let refused = reqwest::get(format!("http://127.0.0.1:{}/healthz", child.port)).await;
    assert!(refused.is_err(), "nothing listens after the exit");
}

#[tokio::test]
async fn sigterm_ends_the_real_binary_with_exit_status_0() {
    signal_ends_the_binary_with_status_0("TERM").await;
}

#[tokio::test]
async fn sigint_ends_the_real_binary_with_exit_status_0() {
    signal_ends_the_binary_with_status_0("INT").await;
}

// --- Boot wiring: the binary's own TRUSTED_PROXIES reaches its limiters ----

#[tokio::test]
async fn the_real_binary_ignores_forwarded_for_from_a_peer_outside_trusted_proxies() {
    let app = test_app().await;
    // A documentation range the loopback caller is outside of, so every
    // request below is the same untrusted peer whatever it forwards.
    let child = boot(&app.database, &[("TRUSTED_PROXIES", "192.0.2.0/24")]).await;
    let client = reqwest::Client::new();

    // The auth governor's burst is 10; a refused sign-in costs no mail.
    let mut statuses = Vec::new();
    for n in 0..11 {
        let response = client
            .post(format!("http://127.0.0.1:{}/api/sessions", child.port))
            .header("content-type", "application/json")
            .header("x-forwarded-for", format!("203.0.113.{n}"))
            .body(r#"{"token":"not-a-token"}"#)
            .send()
            .await
            .expect("the child answers");
        statuses.push(response.status().as_u16());
    }
    assert!(
        statuses[..10].iter().all(|status| *status != 429),
        "the burst is admitted: {statuses:?}"
    );
    assert_eq!(
        statuses[10], 429,
        "a spoofed header must not buy a fresh bucket: {statuses:?}"
    );
}

// --- Boot wiring: the security headers go round every merged router ---------

#[tokio::test]
async fn the_real_binary_sends_both_security_headers_from_each_router_it_merges() {
    let app = test_app().await;
    let child = boot(&app.database, &[]).await;
    std::fs::write(
        child._scratch.root.join("avatars").join("stored.png"),
        b"avatar",
    )
    .expect("a stored avatar");

    for (path, content_type) in [
        ("/healthz", "application/json"),
        ("/", "text/html"),
        ("/avatars/stored.png", "image/png"),
    ] {
        let response = reqwest::get(format!("http://127.0.0.1:{}{path}", child.port))
            .await
            .expect("the child answers");
        assert_eq!(response.status().as_u16(), 200, "{path}");
        assert_eq!(
            response.headers().get("content-type").expect("typed"),
            content_type,
            "{path}"
        );
        assert_security_headers(response.headers(), path);
    }
}

// --- Boot wiring: the binary's own SUMMARY_MAIL_SENDS_PER_HOUR ---------------

#[tokio::test]
async fn the_real_binary_refuses_to_boot_on_a_zero_summary_mail_budget() {
    let app = test_app().await;
    // The control: the same binary on the same database boots healthy on a
    // valid budget, so the exit below is the budget's doing and not a child
    // that cannot boot here at all.
    let control = boot(&app.database, &[("SUMMARY_MAIL_SENDS_PER_HOUR", "1")]).await;
    drop(control);
    let (mut process, _scratch) = spawn_binary(
        &app.database.url(),
        free_port(),
        &[("SUMMARY_MAIL_SENDS_PER_HOUR", "0")],
    );
    let status = within(
        Duration::from_secs(30),
        "the binary exits on an invalid summary budget",
        process.wait(),
    )
    .await
    .expect("wait for the child");
    assert!(
        !status.success(),
        "a zero budget is a boot error, never a silent default ({status:?})"
    );
}

#[tokio::test]
async fn the_real_binary_draws_summary_mail_on_its_configured_budget() {
    let app = test_app().await;
    let (owner, session_id) = owner_and_live_session(
        &app,
        Some(json!({
            "emails": ["first@example.com", "second@example.com"],
            "webhookUrl": null
        })),
    )
    .await;
    // A budget of one: whichever recipient the child serves second is refused
    // and settled failed at once. The relay is a port nothing listens on, so
    // the admitted recipient's sends are refused and its leg ends still owed:
    // a relay that answered (a local mailpit on 1025) would send it on the
    // first claim and the retry below would never be exercised.
    let closed_relay = free_port().to_string();
    let child = boot(
        &app.database,
        &[
            ("SUMMARY_MAIL_SENDS_PER_HOUR", "1"),
            ("SMTP_PORT", closed_relay.as_str()),
        ],
    )
    .await;
    let response = reqwest::Client::new()
        .post(format!(
            "http://127.0.0.1:{}/api/net-sessions/{session_id}/close",
            child.port
        ))
        .header("cookie", &owner)
        .send()
        .await
        .expect("the child answers");
    assert_eq!(
        response.status().as_u16(),
        200,
        "the child closes the session"
    );

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let failed = legs_of(&app.pool, session_id)
            .await
            .iter()
            .filter(|(state, _, _)| state == "failed")
            .count();
        if failed == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "one email leg must be refused by the child's configured budget"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The pair, not the one: the admitted recipient must outlive its own retry.
    // The child's sweeper claims it a second time (due 30 s after the first
    // claim, on a 30 s tick); that retry draws nothing, so the budget its first
    // claim spent must never fail it, and it ends still owed.
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let legs = legs_of(&app.pool, session_id).await;
        let failed = legs
            .iter()
            .filter(|(state, _, _)| state == "failed")
            .count();
        assert_eq!(
            failed, 1,
            "only the refused recipient is failed; the admitted one keeps its retry: {legs:?}"
        );
        let retried_and_still_owed = legs
            .iter()
            .any(|(state, claimed, attempts)| state == "pending" && !claimed && *attempts >= 2);
        if retried_and_still_owed {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the admitted recipient is retried by the child's sweeper: {legs:?}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

// --- Boot wiring: the binary's own DATABASE_MAX_CONNECTIONS / ACQUIRE_TIMEOUT ---

/// Spawns the binary with `extra_env` and reports whether it exited unsuccessfully
/// within the window, rather than booting and serving.
async fn refuses_to_boot(
    database: &support::postgres::TestDatabase,
    extra_env: &[(&str, &str)],
) -> bool {
    let (mut process, _scratch) = spawn_binary(&database.url(), free_port(), extra_env);
    match tokio::time::timeout(Duration::from_secs(20), process.wait()).await {
        Ok(status) => !status.expect("wait for the child").success(),
        Err(_) => false,
    }
}

#[tokio::test]
async fn the_real_binary_refuses_to_boot_on_an_invalid_pool_setting() {
    let app = test_app().await;
    // The control: valid values for both boot healthy on the same database, so
    // each exit below is that value's doing.
    let control = boot(
        &app.database,
        &[
            ("DATABASE_MAX_CONNECTIONS", "4"),
            ("DATABASE_ACQUIRE_TIMEOUT_SECS", "2"),
        ],
    )
    .await;
    drop(control);
    for (name, value) in [
        ("DATABASE_MAX_CONNECTIONS", "0"),
        ("DATABASE_MAX_CONNECTIONS", "1001"),
        ("DATABASE_ACQUIRE_TIMEOUT_SECS", "0"),
        ("DATABASE_ACQUIRE_TIMEOUT_SECS", "301"),
    ] {
        assert!(
            refuses_to_boot(&app.database, &[(name, value)]).await,
            "{name}={value} is a boot error, never a silent default"
        );
    }
}

// --- Boot wiring: the binary's own SMTP_* settings ---------------------------

#[tokio::test]
async fn the_real_binary_refuses_smtp_that_would_send_in_clear_off_this_host() {
    let app = test_app().await;
    // A name that cannot resolve: boot opens no SMTP connection, so healthy
    // here means the settings were accepted, not that a relay answered.
    let remote = ("SMTP_HOST", "relay.invalid");
    let username = ("SMTP_USERNAME", "relay-user");
    let password = ("SMTP_PASSWORD", "relay-password");

    // Each pair differs in the one variable that decides it.
    drop(boot(&app.database, &[remote, username]).await);
    drop(boot(&app.database, &[remote, ("SMTP_ALLOW_PLAINTEXT", "true")]).await);
    assert!(
        refuses_to_boot(&app.database, &[remote]).await,
        "a remote relay with no login and no opt-in is a boot error"
    );

    // On localhost, where the refusal above cannot be what stops it.
    drop(boot(&app.database, &[username, password]).await);
    assert!(
        refuses_to_boot(&app.database, &[password]).await,
        "a password with no username is a boot error"
    );
}

/// How many of this database's backends are waiting on a lock right now.
async fn lock_waiters(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database() AND wait_event_type = 'Lock'",
    )
    .fetch_one(pool)
    .await
    .expect("read pg_stat_activity")
}

/// Holds the sign-in sessions table so every authenticated request blocks on
/// its first read, after it has taken a pooled connection.
async fn hold_the_sessions_table(pool: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("LOCK TABLE sessions IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .expect("lock the sessions table");
    tx
}

#[tokio::test]
async fn the_real_binary_sizes_its_pool_and_acquire_wait_from_its_environment() {
    let app = test_app().await;
    let cookie = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let child = boot(
        &app.database,
        &[
            ("DATABASE_MAX_CONNECTIONS", "2"),
            ("DATABASE_ACQUIRE_TIMEOUT_SECS", "1"),
        ],
    )
    .await;
    let hold = hold_the_sessions_table(&app.pool).await;

    // Four authenticated reads against a locked table: a pool of two lets two
    // of them reach the lock and starves the others, which give up at the
    // one-second wait.
    let reads: Vec<JoinHandle<Result<u16, reqwest::Error>>> = (0..4)
        .map(|_| {
            let url = format!("http://127.0.0.1:{}/api/accounts/me", child.port);
            let cookie = cookie.clone();
            tokio::spawn(async move {
                let response = reqwest::Client::new()
                    .get(url)
                    .header("cookie", cookie)
                    .send()
                    .await?;
                Ok(response.status().as_u16())
            })
        })
        .collect();
    // Watched for three seconds, well past the one-second wait and well short
    // of the default thirty, while the table stays locked throughout.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut most_waiters = 0;
    while Instant::now() < deadline {
        most_waiters = most_waiters.max(lock_waiters(&app.pool).await);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut answered_early = 0;
    for read in reads {
        if read.is_finished() {
            let status = read
                .await
                .expect("the read task did not panic")
                .expect("the child answers");
            assert!(status >= 500, "a starved read fails: {status}");
            answered_early += 1;
        }
    }

    assert_eq!(
        most_waiters, 2,
        "exactly DATABASE_MAX_CONNECTIONS of the child's connections reach the lock"
    );
    assert!(
        answered_early >= 2,
        "reads starved of a connection fail at DATABASE_ACQUIRE_TIMEOUT_SECS while the table is \
         still locked: {answered_early} answered"
    );
    hold.rollback().await.expect("release the sessions table");
}
