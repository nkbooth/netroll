// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Roster order: reorder, arrange and the order mode.

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};
use netroll_domain::arrange::{self, ArrangeRefusal};
use netroll_domain::authz::Capability;
use netroll_domain::fold::RosterOrderMode;
use netroll_domain::ports::live::{ArrangeOutcome, OrderModeOutcome, ReorderOutcome};
use netroll_domain::session_sm;
use netroll_domain::session_sm::SessionTransitionError;
use serde::Deserialize;
use uuid::Uuid;

use super::reader::SessionReader;
use crate::http::AppJson;
use crate::http::problem::ApiError;
use crate::middleware::consent::ConsentedAccount;
use crate::post_commit::PostCommit;
use crate::state::{AppState, LiveState, RuntimeState};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/net-sessions/{id}/reorder", post(reorder_roster))
        .route("/api/net-sessions/{id}/roster-order", put(arrange_roster))
        .route(
            "/api/net-sessions/{id}/roster-order-mode",
            post(set_roster_order_mode),
        )
}

/// Reorder-the-roster body: a `by` strategy discriminator so the shape is
/// forward-compatible. `precedence` is the only strategy; any other value is a
/// 400. Omitted defaults to `precedence`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReorderRequest {
    #[serde(default = "default_reorder_strategy")]
    by: String,
}

/// The default reorder strategy — `precedence`, the only strategy.
fn default_reorder_strategy() -> String {
    "precedence".to_owned()
}

/// `POST /api/net-sessions/{id}/reorder` — the NCS reorders the SHARED roster by
/// precedence, seen live by every viewer. Requires the
/// `ReorderRoster` capability (Owner/NCS; a Logger/Relay/Participant is 403),
/// preserving 404-before-403. The guard order mirrors the edit handler:
/// 1. `authorize_session(…, ReorderRoster)` — 404 absent, 403 non-NCS, 401 unauth.
/// 2. `ensure_mutable` — a closed session's roster is frozen (409).
/// 3. Reject an unknown `by` strategy (400).
/// 4. `reorder_roster` folds the log, computes the Emergency → Priority → Routine
///    order, and appends it as `roster.arranged {arranged: false}` atomically
///    behind the live-gate, which clears any arrangement.
///
/// The recorded order is the plain precedence order in every mode. Under
/// worked-sink the view partitions it on read, so precedence holds WITHIN each
/// group with the worked block last.
///
/// On a real reorder: POST-COMMIT `publish_commit` the delta so every console (owner
/// and public) folds the same new order, then return the folded summary. A no-op
/// reorder (unarranged and already in precedence order) returns 200 with the
/// current summary and no broadcast — never an error.
async fn reorder_roster(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<ReorderRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::ReorderRoster)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;

    // Only `precedence` is a valid strategy today; the discriminator keeps the
    // shape forward-compatible. Any other value is a 400.
    if body.by != "precedence" {
        return Err(ApiError::validation(
            "reorder strategy must be \"precedence\"",
        ));
    }

    let now = runtime.clock.now_epoch_millis();
    match live
        .session_writes
        .reorder_roster(session_id, Some(current.account_id), now)
        .await?
    {
        ReorderOutcome::Reordered(event) => {
            tracing::info!(
                account_id = %current.account_id,
                net_session_id = %session_id,
                "net session roster reordered"
            );
            // POST-COMMIT publish (the repo already committed the append):
            // notify-only, so a rolled-back reorder never broadcasts. The public
            // WS subscribers get this same broadcast (the redacted serializer
            // projects only the order list — see `public_payload`).
            post_commit
                .publish_after_commit(session_id, vec![event])
                .await?;
        }
        // Unarranged and already in precedence order: no event appended, no
        // broadcast — return the current summary, never an error.
        ReorderOutcome::NoOp => {}
        ReorderOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        ReorderOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    }

    let summary = reader.session_summary(session_id, viewer_role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// Arrange-the-roster body: the whole base order and the order seq it was read
/// at. `expectedOrderSeq` has no default, so a missing or `null` one is a serde
/// rejection, a 400 distinct from any value.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArrangeRequest {
    order: Vec<Uuid>,
    expected_order_seq: u64,
}

/// `PUT /api/net-sessions/{id}/roster-order` — net control sets the base order.
/// A body serde refusal is a 400 first, then an order naming a station twice
/// (400, needing no state), then `ReorderRoster` (404-before-403), then
/// `ensure_writable`, then the repo: a stale `expectedOrderSeq` is 409
/// `/errors/stale-order`, and an order that is not a permutation of the roster
/// is a 400. The same order on an arranged roster answers 200 and appends
/// nothing. Post-commit `publish_commit` of the one event; 200 with the summary.
async fn arrange_roster(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<ArrangeRequest>,
) -> Result<Response, ApiError> {
    // Before authorization, as the ruled refusal order has it: a duplicate is a
    // malformed body whatever the session or the caller's role.
    arrange::refuse_duplicates(&body.order).map_err(arrange_refusal)?;
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::ReorderRoster)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;

    let now = runtime.clock.now_epoch_millis();
    match live
        .session_writes
        .arrange_roster(
            session_id,
            &body.order,
            body.expected_order_seq,
            Some(current.account_id),
            now,
        )
        .await?
    {
        ArrangeOutcome::Arranged(event) => {
            tracing::info!(
                account_id = %current.account_id,
                net_session_id = %session_id,
                "net session roster arranged"
            );
            post_commit
                .publish_after_commit(session_id, vec![event])
                .await?;
        }
        ArrangeOutcome::NoOp => {}
        ArrangeOutcome::Refused(refusal) => return Err(arrange_refusal(refusal)),
        ArrangeOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        ArrangeOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    }
    let summary = reader.session_summary(session_id, viewer_role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}

fn arrange_refusal(refusal: ArrangeRefusal) -> ApiError {
    match refusal {
        ArrangeRefusal::Duplicate => ApiError::validation("The order names a station twice."),
        ArrangeRefusal::StaleOrder => ApiError::StaleOrder,
        ArrangeRefusal::NotThePermutation => {
            ApiError::validation("The order must name every station on the roster once.")
        }
    }
}

/// Set-roster-order-mode body: the standing ordering mode as its lowercase-kebab
/// token.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RosterOrderModeRequest {
    mode: String,
}

/// `POST /api/net-sessions/{id}/roster-order-mode` — the NCS sets the session's
/// standing roster ordering mode, seen live by every viewer.
/// Requires the `SetRosterOrderMode` capability (Owner/NCS; a Logger/Relay/
/// Participant is 403), preserving 404-before-403. The guard order mirrors the
/// reorder handler:
/// 1. `authorize_session(…, SetRosterOrderMode)` — 404 absent, 403 non-NCS.
/// 2. `ensure_writable` — a closed or stalled session's roster is frozen (409).
/// 3. Reject an out-of-vocabulary mode token (400).
/// 4. `set_roster_order_mode` folds the log, skips an unchanged mode, and
///    appends `roster.order-mode-set` atomically.
///
/// The event is published POST-COMMIT; each console applies the view the mode
/// names. A no-op (already in the requested mode) returns 200 with the current
/// summary and no broadcast.
async fn set_roster_order_mode(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<RosterOrderModeRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::SetRosterOrderMode)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;

    let mode = RosterOrderMode::try_from(body.mode.as_str())
        .map_err(|_| ApiError::validation("mode must be \"manual\" or \"worked-sink\""))?;

    let now = runtime.clock.now_epoch_millis();
    match live
        .session_writes
        .set_roster_order_mode(session_id, mode, Some(current.account_id), now)
        .await?
    {
        OrderModeOutcome::Set(mode_set) => {
            tracing::info!(
                account_id = %current.account_id,
                net_session_id = %session_id,
                "net session roster order mode set"
            );
            post_commit
                .publish_after_commit(session_id, vec![mode_set])
                .await?;
        }
        OrderModeOutcome::NoOp => {}
        OrderModeOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        OrderModeOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    }

    let summary = reader.session_summary(session_id, viewer_role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}
