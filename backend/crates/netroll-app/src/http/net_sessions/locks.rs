// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The advisory soft lock an operator holds while editing a check-in.

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use netroll_domain::authz::{Capability, logged_check_in, role_has};
use netroll_domain::fold::replay;
use serde::Serialize;
use uuid::Uuid;

use super::reader::SessionReader;
use crate::http::problem::ApiError;
use crate::http::rfc3339;
use crate::middleware::consent::ConsentedAccount;
use crate::middleware::session::CurrentAccount;
use crate::state::{AppState, IdentityState, LiveState, RuntimeState};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/net-sessions/{id}/check-ins/{check_in_id}/lock",
        post(acquire_lock).delete(release_lock),
    )
}

/// The soft-lock lease body returned on acquire/renew.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LockBody {
    holder_callsign: String,
    expires_at: String,
}

/// Loads the session and admits the caller to a check-in's soft-lock: any
/// `EditCheckIn` holder, or a Relay on a check-in it logged itself (the Details
/// sheet's lock). 404 for an absent session, decided before authority; 403
/// otherwise, including a check-in that is not in the roster.
async fn authorize_lock(
    reader: &SessionReader,
    live: &LiveState,
    session_id: Uuid,
    current: CurrentAccount,
    check_in_id: Uuid,
) -> Result<(), ApiError> {
    let (_, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::LogCheckIn)
        .await?;
    if role_has(viewer_role, Capability::EditCheckIn) {
        return Ok(());
    }
    let events = live.session_events.events_since(session_id, 0).await?;
    let logged = replay(&events, 0).roster.iter().any(|e| {
        e.check_in_id == check_in_id && logged_check_in(e.source, e.added_by, current.account_id)
    });
    if logged {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

/// `POST /api/net-sessions/{id}/check-ins/{check_in_id}/lock` — acquires OR (if
/// the caller already holds it) RENEWS the soft-lock lease.
/// Requires `EditCheckIn`, or a Relay on a check-in it logged (404-before-403).
/// A DIFFERENT account's valid lease → 409 `lock-held` naming the holder. On acquire/renew, broadcasts a `lock`
/// frame to OTHER consoles and returns the lease.
async fn acquire_lock(
    State(reader): State<SessionReader>,
    State(identity): State<IdentityState>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    ConsentedAccount(current): ConsentedAccount,
    Path((session_id, check_in_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<LockBody>, ApiError> {
    authorize_lock(&reader, &live, session_id, current, check_in_id).await?;

    // The holder's callsign labels the "X is editing…" indicator on other
    // consoles. A staff operator always has a reserved callsign (net creation /
    // role-grant both require one); default defensively if somehow absent.
    let account = identity
        .accounts
        .find_by_id(current.account_id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    let holder_callsign = account.callsign.unwrap_or_default();

    let now = runtime.clock.now_epoch_millis();
    match live.session_locks.acquire(
        session_id,
        check_in_id,
        current.account_id,
        &holder_callsign,
        now,
    ) {
        crate::ws::locks::AcquireOutcome::Acquired(lease) => {
            live.hub.publish_lock(
                session_id,
                crate::ws::hub::LockDelta {
                    check_in_id,
                    holder_callsign: Some(lease.holder_callsign.clone()),
                    expires_at_millis: Some(lease.expires_at_millis),
                },
            );
            Ok(Json(LockBody {
                holder_callsign: lease.holder_callsign,
                expires_at: rfc3339(lease.expires_at_millis),
            }))
        }
        crate::ws::locks::AcquireOutcome::Held(holder) => Err(ApiError::LockHeld(holder)),
    }
}

/// `DELETE /api/net-sessions/{id}/check-ins/{check_in_id}/lock` — releases the
/// lease. Admitted as [`acquire_lock`] is. Only the holder releases;
/// idempotent (releasing an absent/expired lease is still 204). Broadcasts a holder-null `lock` frame
/// only when a lease was actually freed.
async fn release_lock(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    ConsentedAccount(current): ConsentedAccount,
    Path((session_id, check_in_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    authorize_lock(&reader, &live, session_id, current, check_in_id).await?;

    let now = runtime.clock.now_epoch_millis();
    if live
        .session_locks
        .release(session_id, check_in_id, current.account_id, now)
    {
        live.hub.publish_lock(
            session_id,
            crate::ws::hub::LockDelta {
                check_in_id,
                holder_callsign: None,
                expires_at_millis: None,
            },
        );
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
