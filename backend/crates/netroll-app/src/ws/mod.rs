// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! WebSocket transport: snapshot, then delta-since-seq.
//!
//! A client receives the folded summary once, or on a `?since=N>0` resume a replay
//! ending in a `next` frame, then each new event and one `next` frame per commit.
//! Fan-out is in-process; Postgres remains the ordering authority and recovery source.

pub mod cap;
pub mod hub;
pub mod locks;
pub mod presence;
pub mod protocol;
pub mod publisher;

use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use netroll_domain::authz::Capability;
use serde::Deserialize;
use uuid::Uuid;

use crate::http::AppQuery;
use crate::http::client_ip::SocketCapKey;
use crate::http::problem::ApiError;
use crate::middleware::consent::ConsentedAccount;
use crate::state::{AppState, LiveState, RuntimeState};
use crate::use_cases::owner_socket::OwnerSocket;

/// The largest inbound frame, and the largest inbound message, either socket
/// accepts. Clients send no data frames at all, and a control frame is at most
/// 125 bytes, so nothing legitimate comes near it; past it the socket ends.
pub const MAX_INBOUND_WS_BYTES: usize = 4 * 1024;

/// Refuses a cross-origin WS upgrade when a browser sends an `Origin` that does
/// not match this deployment.
///
/// `SameSite=Lax` on the session cookie already blocks a cross-site page's
/// handshake from attaching it, but a WS handshake is a subresource fetch and
/// not same-origin-policy-protected, so this is defense-in-depth against
/// cross-site WebSocket hijacking. A request with NO `Origin` — any non-browser
/// client — passes: browsers always send one, so its absence is not itself a
/// hijacking signal.
fn origin_is_allowed(headers: &HeaderMap, public_base_url: &str) -> bool {
    match headers.get(axum::http::header::ORIGIN) {
        None => true,
        Some(value) => match value.to_str() {
            Ok(origin) => origin.eq_ignore_ascii_case(public_base_url),
            Err(_) => false,
        },
    }
}

/// The `?since=` resume cursor: the `seq` the client last folded. Absent → 0
/// → a full snapshot then live deltas; `N>0` → no snapshot, replay `seq>N`.
///
/// Read through [`crate::http::AppQuery`], not axum's `Query`, so a non-numeric
/// `?since=` is refused as a 400 problem+json rather than axum's `text/plain`
/// default. The public upgrade is account-less, so that rejection is
/// anonymously observable.
#[derive(Deserialize)]
pub(crate) struct WsQuery {
    #[serde(default)]
    since: u64,
}

impl crate::http::QueryKeyPolicy for WsQuery {
    const REASON: &'static str = "both WS upgrades serve a full snapshot then live events, \
         so a dropped ?since= replays a superset rather than answering something else";
}

impl crate::http::LenientQuery for WsQuery {}

/// The session-gated WebSocket route, merged into the protected tree behind
/// `require_session`.
pub fn ws_routes() -> Router<AppState> {
    Router::new().route("/api/net-sessions/{id}/ws", get(session_ws))
}

/// The PUBLIC, account-less WebSocket route, merged into
/// `public_read_routes()` so it rides the read IP governor and sits OUTSIDE
/// `require_session`. No cookie, no owner authz, and the snapshot and deltas
/// are REDACTED. Its `live/ws` literal is distinct from the owner `ws` literal,
/// so there is no matchit collision.
pub fn public_ws_routes() -> Router<AppState> {
    Router::new().route("/api/net-sessions/{id}/live/ws", get(public_session_ws))
}

/// `GET /api/net-sessions/{id}/ws` — upgrades to a WebSocket after the
/// `ViewConsole` capability check.
///
/// The authz decision happens BEFORE the upgrade, so a non-staff account gets a
/// 403, a missing session a 404 and an unauthenticated request a 401, all as
/// problem+json, and no socket ever opens.
///
/// The SAME check re-runs periodically for the life of the connection — see
/// `conn::handle_socket`'s keepalive-tick arm — so a co-owner removed, or a
/// staff member whose role is revoked mid-connection, loses `ViewConsole`
/// rather than keeping an already-open stream alive indefinitely. That tick
/// also re-checks `disabled_at`: the account-disabled gate and the bulk session
/// revocation both take effect only at HTTP-request time, so this, the one
/// long-lived authenticated surface, would otherwise survive a disable.
async fn session_ws(
    State(owner): State<OwnerSocket>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    headers: HeaderMap,
    // Who asks, from where, and for which session: extracted in this order.
    (ConsentedAccount(current), SocketCapKey(client_key), Path(session_id)): (
        ConsentedAccount,
        SocketCapKey,
        Path<Uuid>,
    ),
    AppQuery(params): AppQuery<WsQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    // Cross-site WebSocket hijacking defense-in-depth, before any DB work.
    if !origin_is_allowed(&headers, &runtime.public_base_url) {
        return Err(ApiError::Forbidden);
    }
    // ViewConsole capability over the session's roles (404-before-403).
    let account_id = current.account_id;
    owner
        .access
        .authorize_session_role(session_id, account_id, Capability::ViewConsole)
        .await?;
    // After authorization, so a caller who could never open this socket is
    // answered for that and does not learn how full the instance is.
    let permit = live.socket_cap.try_admit(client_key)?;
    let since = params.since;
    // Tracked, not spawned again: axum owns the spawn, and stops counting the
    // connection at the 101, so only the tracker makes the drain wait for it.
    // The permit lives inside the tracked future, so the slot is held exactly
    // as long as the socket, and freed if the handshake never completes.
    let shutdown = runtime.shutdown.clone();
    Ok(capped(ws).on_upgrade(move |socket| {
        shutdown.track(async move {
            let _permit = permit;
            conn::handle_socket(owner, live, runtime, session_id, account_id, since, socket).await
        })
    }))
}

/// Applies the inbound cap to an upgrade: an over-cap frame is refused on its
/// header, before its payload is buffered.
fn capped(ws: WebSocketUpgrade) -> WebSocketUpgrade {
    ws.max_message_size(MAX_INBOUND_WS_BYTES)
        .max_frame_size(MAX_INBOUND_WS_BYTES)
}

/// `GET /api/net-sessions/{id}/live/ws` — the PUBLIC, account-less WebSocket.
///
/// Mirrors [`session_ws`] with NO role check and NO periodic
/// re-auth tick: the session id in the URL is the read capability. It KEEPS the
/// cross-site origin check and the invalid-`since` 1008 close. The snapshot and
/// every delta are redacted, so no operator account id and no internal net id
/// ever crosses this stream.
async fn public_session_ws(
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    headers: HeaderMap,
    SocketCapKey(client_key): SocketCapKey,
    Path(session_id): Path<Uuid>,
    AppQuery(params): AppQuery<WsQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    // Cross-site WebSocket hijacking defense-in-depth — checked before any DB
    // work (kept from the owner WS; the public stream carries no cookie, but a
    // cross-origin page opening it is still not this deployment's traffic).
    if !origin_is_allowed(&headers, &runtime.public_base_url) {
        return Err(ApiError::Forbidden);
    }
    // The public ceiling, not the whole cap: the rest is the owner route's.
    let permit = live.socket_cap.try_admit_public(client_key)?;
    let since = params.since;
    let shutdown = runtime.shutdown.clone();
    Ok(capped(ws).on_upgrade(move |socket| {
        shutdown.track(async move {
            let _permit = permit;
            conn::handle_public_socket(live, runtime, session_id, since, socket).await
        })
    }))
}

mod conn {
    use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
    use tokio::sync::broadcast::error::RecvError;
    use uuid::Uuid;

    use netroll_domain::ports::storage::StorageError;

    use super::hub::HubMessage;
    use super::protocol::{PublicServerMessage, ServerMessage};
    use crate::http::net_sessions::{public_view_from_row, summary_of};
    use crate::http::problem::ApiError;
    use crate::state::{LiveState, RuntimeState};
    use crate::use_cases::owner_socket::{Eviction, OpenRefusal, Opening, OwnerSocket};
    use crate::use_cases::session_read::{CatchUp, next_at};

    /// The reason a socket is closed when the session's stored log is too old
    /// to be replayed.
    ///
    /// Named, not silent. Every other fallible step on the snapshot path
    /// returns quietly BECAUSE the client recovers by reconnecting — but this
    /// failure is permanent, so a quiet drop would put the console into an
    /// endless reconnect loop against a log that will never load, showing
    /// nothing and explaining nothing. The HTTP surfaces answer 410 with a
    /// `detail`; this is the same answer in the transport's own vocabulary.
    const UNREPLAYABLE_LOG_CLOSE_REASON: &str =
        "this net's log predates its connection list and can no longer be opened";

    /// Closes the socket with a policy-violation frame and a short reason —
    /// the shared shape for every post-upgrade rejection this connection can
    /// raise against itself (an invalid resume cursor, a revoked
    /// authorization, a log that can never be replayed) once it's already
    /// streaming.
    async fn close_with_policy_violation(socket: &mut WebSocket, reason: &str) {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: close_code::POLICY,
                reason: reason.into(),
            })))
            .await;
    }

    /// Closes the socket with `1001 Going Away`: the server is stopping, and the
    /// client reconnects with `since` to whichever process comes up next.
    async fn close_going_away(socket: &mut WebSocket) {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: close_code::AWAY,
                reason: crate::shutdown::GOING_AWAY_REASON.into(),
            })))
            .await;
    }

    /// Records the commit→WS-send propagation latency: from `hub.publish`,
    /// post-commit, to this task's send of the `event` frame, excluding device
    /// render. Only the session id, seq and elapsed millis are emitted, never a
    /// callsign or payload.
    fn record_propagation(
        live: &LiveState,
        session_id: Uuid,
        seq: u64,
        elapsed: std::time::Duration,
    ) {
        tracing::debug!(
            net_session_id = %session_id,
            seq,
            latency_ms = elapsed.as_millis() as u64,
            "ws event propagation latency"
        );
        if let Some(sink) = &live.ws_latency_sink {
            sink.lock()
                .expect("ws latency sink is not poisoned")
                .push(elapsed);
        }
    }

    /// Serializes and sends one server frame as a JSON text frame.
    async fn send_message(
        socket: &mut WebSocket,
        message: &ServerMessage,
    ) -> Result<(), axum::Error> {
        let text = serde_json::to_string(message).expect("ServerMessage serializes");
        socket.send(Message::Text(text.into())).await
    }

    /// Serializes and sends one REDACTED public server frame as a JSON text frame.
    async fn send_public_message(
        socket: &mut WebSocket,
        message: &PublicServerMessage,
    ) -> Result<(), axum::Error> {
        let text = serde_json::to_string(message).expect("PublicServerMessage serializes");
        socket.send(Message::Text(text.into())).await
    }

    /// Logs a storage read on a socket path that failed, by its class.
    fn log_storage_read(session_id: Uuid, error: &StorageError) {
        tracing::warn!(
            net_session_id = %session_id,
            class = error.class().as_str(),
            sqlstate = error.sqlstate(),
            "socket storage read failed"
        );
    }

    /// [`log_storage_read`] for a read that answers through `ApiError`; a
    /// refusal (not found, forbidden) is not a storage failure and is quiet.
    fn log_api_read(session_id: Uuid, error: &ApiError) {
        if let ApiError::Database(error) | ApiError::StorageUnavailable(error) = error {
            log_storage_read(session_id, error);
        }
    }

    /// Logs a send or receive that failed. At `info`: a phone sleeping or a
    /// lid closing ends a socket this way, so it is not a fault.
    fn log_transport(session_id: Uuid, error: &axum::Error) {
        tracing::info!(
            net_session_id = %session_id,
            class = transport_class(error),
            "socket transport failed"
        );
    }

    /// `io` when an I/O error is anywhere in the source chain, else
    /// `protocol`: coarse on purpose, read from the chain so no transport
    /// crate is named.
    fn transport_class(error: &axum::Error) -> &'static str {
        let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
        while let Some(current) = cause {
            if current.is::<std::io::Error>() {
                return "io";
            }
            cause = current.source();
        }
        "protocol"
    }

    /// Logs a receiver that fell behind the ring, before its recovery.
    fn log_lagged(session_id: Uuid, skipped: u64) {
        tracing::info!(
            net_session_id = %session_id,
            skipped,
            "socket fell behind; recovering from storage"
        );
    }

    /// Drives one PUBLIC, account-less connection: the redacted parallel of
    /// [`handle_socket`]. Same subscribe-before-read correctness and the same
    /// live loop, but the snapshot and every delta are redacted and the
    /// keepalive tick is a plain liveness Ping with NO owner re-authorization.
    pub(super) async fn handle_public_socket(
        live: LiveState,
        runtime: RuntimeState,
        session_id: Uuid,
        since: u64,
        mut socket: WebSocket,
    ) {
        // An upgrade that completed after the signal is closed, not served.
        if runtime.shutdown.is_cancelled() {
            close_going_away(&mut socket).await;
            return;
        }
        // Subscribe BEFORE the DB read so an event committed during connect is
        // captured — no gap. The `seq > last_seq_sent` filter drops the
        // boundary duplicate (identical to the owner handler's core).
        let mut rx = live.hub.subscribe(session_id);
        let mut last_seq_sent = since;

        if since == 0 {
            let row = match live.net_sessions.find(session_id).await {
                Ok(Some(row)) => row,
                // The decode fails HERE, before the view is built, and a
                // permanent refusal must close with a REASON: every other
                // outcome is a quiet drop the client recovers from by
                // reconnecting, and this one never will.
                Err(err) if err.is_unreplayable() => {
                    close_with_policy_violation(&mut socket, UNREPLAYABLE_LOG_CLOSE_REASON).await;
                    return;
                }
                Err(error) => {
                    log_storage_read(session_id, &error);
                    return;
                }
                Ok(None) => return,
            };
            let view = match public_view_from_row(&live, &row).await {
                Ok(view) => view,
                // A permanent refusal closes with a REASON;
                // every other error stays a quiet drop the client recovers from.
                Err(ApiError::UnreplayableLog) => {
                    close_with_policy_violation(&mut socket, UNREPLAYABLE_LOG_CLOSE_REASON).await;
                    return;
                }
                Err(error) => {
                    log_api_read(session_id, &error);
                    return;
                }
            };
            last_seq_sent = view.latest_seq;
            let snapshot = PublicServerMessage::Snapshot {
                session: Box::new(view),
            };
            if let Err(error) = send_public_message(&mut socket, &snapshot).await {
                log_transport(session_id, &error);
                return;
            }
        } else {
            let row = match live.net_sessions.find(session_id).await {
                Ok(Some(row)) => row,
                // The decode fails HERE, before the view is built, and a
                // permanent refusal must close with a REASON: every other
                // outcome is a quiet drop the client recovers from by
                // reconnecting, and this one never will.
                Err(err) if err.is_unreplayable() => {
                    close_with_policy_violation(&mut socket, UNREPLAYABLE_LOG_CLOSE_REASON).await;
                    return;
                }
                Err(error) => {
                    log_storage_read(session_id, &error);
                    return;
                }
                Ok(None) => return,
            };
            if since > row.last_seq as u64 {
                close_with_policy_violation(
                    &mut socket,
                    "since exceeds the session's latest sequence",
                )
                .await;
                return;
            }
            let events = match live.session_events.events_since(session_id, since).await {
                Ok(events) => events,
                // A resume whose log carries an unreplayable event is refused
                // the same way a fresh subscribe is.
                Err(ref err) if err.is_unreplayable() => {
                    close_with_policy_violation(&mut socket, UNREPLAYABLE_LOG_CLOSE_REASON).await;
                    return;
                }
                Err(error) => {
                    log_storage_read(session_id, &error);
                    return;
                }
            };
            for event in &events {
                if let Err(error) =
                    send_public_message(&mut socket, &PublicServerMessage::event(event)).await
                {
                    log_transport(session_id, &error);
                    return;
                }
                last_seq_sent = event.seq;
            }
            // A resume has no snapshot to carry `next`, so it ends with a frame.
            let delta = match next_at(live.session_events.as_ref(), session_id, last_seq_sent).await
            {
                Ok(delta) => delta,
                // The frame folds the whole log where the replay read only past
                // `since`, so an event this version can no longer read, at or
                // below the cursor, is first met here. Refused by name, as above.
                Err(ref err) if err.is_unreplayable() => {
                    close_with_policy_violation(&mut socket, UNREPLAYABLE_LOG_CLOSE_REASON).await;
                    return;
                }
                Err(error) => {
                    log_storage_read(session_id, &error);
                    return;
                }
            };
            if let Err(error) =
                send_public_message(&mut socket, &PublicServerMessage::next(&delta)).await
            {
                log_transport(session_id, &error);
                return;
            }
        }

        let mut keepalive = tokio::time::interval(live.ws_keepalive_interval);
        keepalive.tick().await; // consume the immediate first tick

        loop {
            tokio::select! {
                () = runtime.shutdown.cancelled() => {
                    close_going_away(&mut socket).await;
                    break;
                }
                inbound = socket.recv() => {
                    match inbound {
                        None => break,
                        Some(Err(error)) => {
                            log_transport(session_id, &error);
                            break;
                        }
                        Some(Ok(message)) => match message {
                            Message::Close(_) => break,
                            // Structurally read-only — ignore any client data frame.
                            Message::Text(_) | Message::Binary(_) => {}
                            Message::Ping(_) | Message::Pong(_) => {}
                        },
                    }
                }
                received = rx.recv() => {
                    match received {
                        Ok(HubMessage::Event(published)) => {
                            if published.event.seq > last_seq_sent {
                                if let Err(error) = send_public_message(
                                    &mut socket,
                                    &PublicServerMessage::event(&published.event),
                                )
                                .await
                                {
                                    log_transport(session_id, &error);
                                    break;
                                }
                                last_seq_sent = published.event.seq;
                            }
                        }
                        // The PUBLIC stream NEVER emits lock frames: a soft-lock
                        // is an operator-console concern.
                        Ok(HubMessage::Lock(_)) => {}
                        // Held back when its seq is beyond what this socket sent:
                        // a client built before this frame folds it as an event,
                        // and a seq above its cursor would skip events it never
                        // received. Publishing events first makes that unreachable.
                        Ok(HubMessage::Next(delta)) => {
                            if delta.seq <= last_seq_sent
                                && let Err(error) = send_public_message(
                                    &mut socket,
                                    &PublicServerMessage::next(&delta),
                                )
                                .await
                            {
                                log_transport(session_id, &error);
                                break;
                            }
                        }
                        // Lagged: recover the gap from Postgres (the ordering
                        // authority), redacting each recovered event.
                        Err(RecvError::Lagged(skipped)) => {
                            log_lagged(session_id, skipped);
                            match live.session_events.events_since(session_id, last_seq_sent).await {
                                Ok(events) => {
                                    for event in &events {
                                        if event.seq > last_seq_sent {
                                            if let Err(error) = send_public_message(
                                                &mut socket,
                                                &PublicServerMessage::event(event),
                                            )
                                            .await
                                            {
                                                log_transport(session_id, &error);
                                                return;
                                            }
                                            last_seq_sent = event.seq;
                                        }
                                    }
                                }
                                Err(error) => {
                                    log_storage_read(session_id, &error);
                                    break;
                                }
                            }
                            // The ring dropped whatever next frames it held.
                            let delta = match next_at(live.session_events.as_ref(), session_id, last_seq_sent).await {
                                Ok(delta) => delta,
                                Err(error) => {
                                    log_storage_read(session_id, &error);
                                    break;
                                }
                            };
                            if let Err(error) = send_public_message(&mut socket, &PublicServerMessage::next(&delta))
                                .await
                            {
                                log_transport(session_id, &error);
                                break;
                            }
                        }
                        Err(RecvError::Closed) => break,
                    }
                }
                _ = keepalive.tick() => {
                    // A plain liveness Ping — NO owner re-authorization (the
                    // public stream has no owner to revoke).
                    if let Err(error) = socket.send(Message::Ping(Vec::new().into())).await {
                        log_transport(session_id, &error);
                        break;
                    }
                }
            }
        }
    }

    /// Why sending a [`CatchUp`] stopped.
    enum CatchUpEnd {
        Transport(axum::Error),
        Storage(StorageError),
    }

    // The events go out even when the next station could not be read; that failure
    // is reported after them.
    async fn send_catch_up(
        socket: &mut WebSocket,
        catch_up: CatchUp,
        last_seq_sent: &mut u64,
    ) -> Result<(), CatchUpEnd> {
        for event in &catch_up.events {
            send_message(socket, &ServerMessage::event(event))
                .await
                .map_err(CatchUpEnd::Transport)?;
            *last_seq_sent = event.seq;
        }
        // Neither a resume nor a recovery has a snapshot to carry `next`, so each
        // ends with a frame.
        let delta = catch_up.next.map_err(CatchUpEnd::Storage)?;
        send_message(socket, &ServerMessage::next(&delta))
            .await
            .map_err(CatchUpEnd::Transport)
    }

    /// Drives one WebSocket connection: the opening [`OwnerSocket::open`] reads,
    /// then a single `tokio::select!` loop over inbound frames, the
    /// broadcast receiver and a keepalive Ping, with Lagged recovery from
    /// Postgres. The connection never appends events.
    pub(super) async fn handle_socket(
        owner: OwnerSocket,
        live: LiveState,
        runtime: RuntimeState,
        session_id: Uuid,
        account_id: Uuid,
        since: u64,
        mut socket: WebSocket,
    ) {
        // Before the heartbeat and the subscribe, so this exit owes no cleanup.
        if runtime.shutdown.is_cancelled() {
            close_going_away(&mut socket).await;
            return;
        }
        let (mut rx, opening) = owner.open(session_id, account_id, since).await;
        // The `seq > last_seq_sent` filter below drops the boundary duplicate.
        let mut last_seq_sent = since;
        let attendance = match opening {
            // Fresh connect: send the folded snapshot once, first, through the
            // same projection the HTTP summary uses.
            Opening::Snapshot {
                read,
                role,
                attendance,
            } => {
                let summary = summary_of(&read, role);
                last_seq_sent = summary.latest_seq;
                let snapshot = ServerMessage::Snapshot {
                    session: Box::new(summary),
                };
                if let Err(error) = send_message(&mut socket, &snapshot).await {
                    log_transport(session_id, &error);
                    owner.leave(&attendance);
                    return;
                }
                attendance
            }
            // Resume: NO snapshot; replay events with seq > since in order.
            Opening::Replay {
                catch_up,
                attendance,
            } => {
                if let Err(end) = send_catch_up(&mut socket, catch_up, &mut last_seq_sent).await {
                    owner.leave(&attendance);
                    match end {
                        CatchUpEnd::Transport(error) => log_transport(session_id, &error),
                        // Met here and not in the replay, which read only past
                        // `since`; see the public task. Refused by name.
                        CatchUpEnd::Storage(error) if error.is_unreplayable() => {
                            close_with_policy_violation(&mut socket, UNREPLAYABLE_LOG_CLOSE_REASON)
                                .await;
                        }
                        CatchUpEnd::Storage(error) => log_storage_read(session_id, &error),
                    }
                    return;
                }
                attendance
            }
            Opening::Refused(refusal) => {
                let reason = match refusal {
                    OpenRefusal::Unreadable => UNREPLAYABLE_LOG_CLOSE_REASON,
                    OpenRefusal::CursorAhead => "since exceeds the session's latest sequence",
                };
                close_with_policy_violation(&mut socket, reason).await;
                return;
            }
            // A read error is logged; either way the socket closes and the
            // client reconnects and recovers from Postgres.
            Opening::Gone(failure) => {
                if let Some(error) = failure {
                    log_storage_read(session_id, &error);
                }
                return;
            }
        };

        let mut keepalive = tokio::time::interval(live.ws_keepalive_interval);
        keepalive.tick().await; // consume the immediate first tick

        // Every exit is a `break`, never a `return`: the lock-release below must
        // fire on each of them.
        loop {
            tokio::select! {
                () = runtime.shutdown.cancelled() => {
                    close_going_away(&mut socket).await;
                    break;
                }
                inbound = socket.recv() => {
                    match inbound {
                        // Peer closed, the transport errored, or a frame broke
                        // the inbound cap: end the task through the cleanup.
                        None => break,
                        Some(Err(error)) => {
                            log_transport(session_id, &error);
                            break;
                        }
                        Some(Ok(message)) => match message {
                            Message::Close(_) => break,
                            // The stream is structurally read-only — ignore any
                            // client data frame; never treat it as a mutation.
                            Message::Text(_) | Message::Binary(_) => {}
                            // axum auto-Pongs a Ping. Either frame shows the client
                            // alive, so it refreshes the account's stall heartbeat.
                            Message::Ping(_) | Message::Pong(_) => {
                                owner.beat(&attendance);
                            }
                        },
                    }
                }
                received = rx.recv() => {
                    match received {
                        Ok(HubMessage::Event(published)) => {
                            // Dedup against what the snapshot/replay already sent.
                            if published.event.seq > last_seq_sent {
                                if let Err(error) = send_message(&mut socket, &ServerMessage::event(&published.event))
                                    .await
                                {
                                    log_transport(session_id, &error);
                                    break;
                                }
                                last_seq_sent = published.event.seq;
                                // The elapsed span is exactly commit → this
                                // WS-send, excluding device render. Only the
                                // live-broadcast arm is steady-state
                                // propagation; the snapshot, replay and
                                // Lagged-recovery paths are catch-up reads.
                                record_propagation(
                                    &live,
                                    session_id,
                                    published.event.seq,
                                    published.published_at.elapsed(),
                                );
                            }
                        }
                        // Held back past `last_seq_sent` for the reason the
                        // public task gives.
                        Ok(HubMessage::Next(delta)) => {
                            if delta.seq <= last_seq_sent
                                && let Err(error) = send_message(&mut socket, &ServerMessage::next(&delta))
                                    .await
                            {
                                log_transport(session_id, &error);
                                break;
                            }
                        }
                        // An ephemeral soft-lock delta. It carries NO seq and
                        // never advances `last_seq_sent`: advisory UI state, not
                        // part of the folded event stream.
                        Ok(HubMessage::Lock(delta)) => {
                            if let Err(error) = send_message(&mut socket, &ServerMessage::lock(&delta))
                                .await
                            {
                                log_transport(session_id, &error);
                                break;
                            }
                        }
                        // The receiver fell behind the ring and dropped
                        // messages, and whatever next frames it held. Recover the gap
                        // from Postgres (the ordering authority), forward it, then
                        // resume — never drop the connection over a best-effort
                        // notification miss.
                        Err(RecvError::Lagged(skipped)) => {
                            log_lagged(session_id, skipped);
                            let caught_up = match owner.recover(session_id, last_seq_sent).await {
                                Ok(catch_up) => {
                                    send_catch_up(&mut socket, catch_up, &mut last_seq_sent).await
                                }
                                Err(error) => Err(CatchUpEnd::Storage(error)),
                            };
                            match caught_up {
                                Ok(()) => {}
                                Err(CatchUpEnd::Transport(error)) => {
                                    log_transport(session_id, &error);
                                    break;
                                }
                                Err(CatchUpEnd::Storage(error)) => {
                                    log_storage_read(session_id, &error);
                                    break;
                                }
                            }
                        }
                        // The session's sender was dropped (no writers left): end.
                        Err(RecvError::Closed) => break,
                    }
                }
                _ = keepalive.tick() => {
                    // On the same cadence as the liveness Ping.
                    let found = owner.recheck(&attendance).await;
                    for error in &found.failures {
                        log_storage_read(session_id, error);
                    }
                    if let Some(eviction) = found.evict {
                        let reason = match eviction {
                            Eviction::Disabled => "account disabled",
                            Eviction::AccessLost => "no longer authorized to view this session",
                            Eviction::SessionGone => "session no longer exists",
                        };
                        close_with_policy_violation(&mut socket, reason).await;
                        break;
                    }
                    if let Err(error) = socket.send(Message::Ping(Vec::new().into())).await {
                        log_transport(session_id, &error);
                        break;
                    }
                    // The tick also refreshes the account's heartbeat: a
                    // still-connected client that never sends an explicit Pong
                    // is nonetheless live.
                    owner.beat(&attendance);
                }
            }
        }

        owner.disconnect(&attendance);
    }

    #[cfg(test)]
    mod tests {
        use std::error::Error as StdError;
        use std::fmt;
        use std::io;

        use super::transport_class;

        /// A transport-crate error that wraps its cause, the way the
        /// WebSocket library wraps a socket failure.
        #[derive(Debug)]
        struct Wrapped(Option<io::Error>);

        impl fmt::Display for Wrapped {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("wrapped")
            }
        }

        impl StdError for Wrapped {
            fn source(&self) -> Option<&(dyn StdError + 'static)> {
                self.0.as_ref().map(|cause| cause as _)
            }
        }

        fn reset() -> io::Error {
            io::Error::from(io::ErrorKind::ConnectionReset)
        }

        #[test]
        fn a_transport_error_with_an_io_error_in_its_chain_is_classed_io() {
            assert_eq!(transport_class(&axum::Error::new(reset())), "io");
            assert_eq!(
                transport_class(&axum::Error::new(Wrapped(Some(reset())))),
                "io",
                "found below the first cause too"
            );
        }

        #[test]
        fn a_transport_error_with_no_io_error_in_its_chain_is_classed_protocol() {
            assert_eq!(
                transport_class(&axum::Error::new(Wrapped(None))),
                "protocol"
            );
        }
    }
}
