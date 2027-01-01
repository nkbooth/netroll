// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The session reads: the owner's, and the account-less public ones, where the
//! id in the URL is the capability.

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::routing::get;
use netroll_domain::authz::Capability;
use serde::Deserialize;
use uuid::Uuid;

use super::reader::SessionReader;
use super::views::{PublicSessionView, SessionSummaryBody, public_view_from_row};
use crate::http::AppQuery;
use crate::http::problem::ApiError;
use crate::middleware::consent::ConsentedAccount;
use crate::state::{AppState, LiveState};
use crate::ws::protocol::WireEvent;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/net-sessions/{id}", get(get_session))
        .route("/api/net-sessions/{id}/events", get(session_events_since))
}

// Joins the tree OUTSIDE `require_session`: a route added here needs no sign-in,
// so it may only answer with redacted bodies.
pub(super) fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/api/net-sessions/{id}/live", get(get_public_session))
        .route(
            "/api/net-sessions/{id}/live/events",
            get(public_session_events_since),
        )
        .merge(crate::ws::public_ws_routes())
}

/// The `?since=` catch-up cursor: the `seq` the client last folded. Absent → 0
/// → the whole log; `N` → only events with `seq > N`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventsQuery {
    #[serde(default)]
    since: u64,
}

impl crate::http::QueryKeyPolicy for EventsQuery {
    const REASON: &'static str = "?since= is a resume cursor with #[serde(default)]; a dropped key yields since=0, a \
         SUPERSET replayed against a seq-keyed fold, not a wrong answer. Same parameter and same \
         semantics as WsQuery, which is exempted by name";
}

impl crate::http::LenientQuery for EventsQuery {}

/// `GET /api/net-sessions/{id}` — the folded summary for reload. Requires
/// `ViewConsole`. The public or participant-facing read is the separate
/// account-less `/live` surface, deliberately NOT opened here.
async fn get_session(
    State(reader): State<SessionReader>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
) -> Result<Json<SessionSummaryBody>, ApiError> {
    // Resolve the viewer's OWN role alongside the ViewConsole gate so the staff
    // summary can carry `viewerRole` without a second read.
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::ViewConsole)
        .await?;
    Ok(Json(
        reader
            .session_summary_from_row(&session, viewer_role)
            .await?,
    ))
}

/// `GET /api/net-sessions/{id}/events?since={seq}` — the HTTP catch-up
/// endpoint: the canonical reconnect path for a client whose
/// socket dropped entirely. It returns the raw ordered event gap (`seq > since`)
/// the client folds, then reopens a WS from its now-current cursor. This is a
/// STATELESS read — unlike the WS `?since=` continuation, there is no live
/// stream to strand, so a caught-up or stale cursor is answered with an empty
/// `200`, not a `1008` close.
///
/// Requires `ViewConsole`, reusing [`SessionReader::load_owned_session`] so this endpoint's
/// authz posture is identical to the WS: non-staff → 403, missing session → 404
/// (decided BEFORE authority), unauthenticated → 401. The account-less read path
/// is the separate `/live` surface, deliberately not opened here.
///
/// Session existence is confirmed by the authz `find` inside
/// `load_owned_session` — never inferred from `events_since`'s
/// empty-on-unknown-session silence. Each event is serialized through the
/// shared [`WireEvent`] element, so a catch-up delta is byte-shape-identical to
/// a live WS `event` frame body.
async fn session_events_since(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppQuery(params): AppQuery<EventsQuery>,
) -> Result<Json<Vec<WireEvent>>, ApiError> {
    // Owner-only + existence (404-before-403) in one read; this find IS the
    // existence authority, so `events_since`'s silence is never trusted to
    // prove the session is real.
    reader.load_owned_session(session_id, current).await?;

    // A cursor above i64::MAX cannot name any real seq (`seq` is bigint-backed
    // and never exceeds i64::MAX), so it is a stale/foreign cursor pointing
    // past everything — the same "nothing newer" case as `since > latest_seq`,
    // answered with an empty 200 rather than the adapter's decode error. It can
    // ONLY arise from a client bug, unlike a merely-stale `since > latest_seq`;
    // the lenient contract is kept so a client mid-reconnect is not broken, and
    // a warning makes the condition visible to operators.
    if params.since > i64::MAX as u64 {
        tracing::warn!(
            net_session_id = %session_id,
            since = params.since,
            "catch-up requested with a since cursor above i64::MAX — cannot name any real \
             seq; likely a client bug, answering with an empty 200 per the lenient resume contract"
        );
        return Ok(Json(Vec::new()));
    }

    let events = live
        .session_events
        .events_since(session_id, params.since)
        .await?;
    let wire: Vec<WireEvent> = events.iter().map(WireEvent::from_event).collect();
    Ok(Json(wire))
}

/// `GET /api/net-sessions/{id}/live` — the REDACTED public snapshot.
/// Account-less: NO session extractor, NO owner authz — the session
/// id in the URL is the read capability (exactly as a link token gates the
/// public net page). A missing session → 404. The body OMITS the operator
/// account ids and internal net ids (see [`PublicSessionView`]).
async fn get_public_session(
    State(live): State<LiveState>,
    Path(session_id): Path<Uuid>,
) -> Result<Json<PublicSessionView>, ApiError> {
    let row = live
        .net_sessions
        .find(session_id)
        .await?
        .ok_or(ApiError::NetSessionNotFound)?;
    Ok(Json(public_view_from_row(&live, &row).await?))
}

/// `GET /api/net-sessions/{id}/live/events?since={seq}` — the REDACTED public
/// catch-up. Mirrors [`session_events_since`] but with NO
/// owner authz (account-less) and the REDACTED [`WireEvent::from_event_public`]
/// serializer, so no `actorId` and no internal net ids appear in any frame. The
/// session `find` is the existence authority — a missing session → 404, never an
/// empty-200 inferred from `events_since`'s silence.
async fn public_session_events_since(
    State(live): State<LiveState>,
    Path(session_id): Path<Uuid>,
    AppQuery(params): AppQuery<EventsQuery>,
) -> Result<Json<Vec<WireEvent>>, ApiError> {
    // The find IS the existence authority (404-on-missing), independent of the
    // events read — the same posture the owner catch-up uses.
    live.net_sessions
        .find(session_id)
        .await?
        .ok_or(ApiError::NetSessionNotFound)?;

    // A cursor above i64::MAX cannot name any real seq — the same lenient
    // empty-200 the owner catch-up returns (a client mid-reconnect must not be
    // broken by a strict-mode change).
    if params.since > i64::MAX as u64 {
        tracing::warn!(
            net_session_id = %session_id,
            since = params.since,
            "public catch-up requested with a since cursor above i64::MAX — answering empty 200"
        );
        return Ok(Json(Vec::new()));
    }

    let events = live
        .session_events
        .events_since(session_id, params.since)
        .await?;
    let wire: Vec<WireEvent> = events.iter().map(WireEvent::from_event_public).collect();
    Ok(Json(wire))
}
