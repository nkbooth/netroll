// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Check-in add, edit, remove and moderate.

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};
use netroll_domain::authz::{Capability, owns_check_in, role_has};
use netroll_domain::event::SessionEvent;
use netroll_domain::fold::replay;
use netroll_domain::ports::live::{EditCheckInOutcome, ModerateOutcome};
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
use crate::use_cases::add_check_in::{AddCheckIn, AddCheckInRequest, AddOutcome};
use crate::use_cases::edit_check_in::{EditCheckIn, EditCheckInRequest};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/net-sessions/{id}/check-ins", post(add_check_in))
        .route(
            "/api/net-sessions/{id}/check-ins/{check_in_id}",
            put(edit_check_in).delete(remove_check_in),
        )
        .route(
            "/api/net-sessions/{id}/check-ins/{check_in_id}/moderate",
            post(moderate_check_in),
        )
}

/// `POST /api/net-sessions/{id}/check-ins` — adds a check-in to a live session,
/// for staff or for the caller themselves; [`AddCheckIn`] holds the rules.
/// Returns the folded summary: 201 when the check-in is
/// added, 200 when it is already recorded and nothing is appended.
async fn add_check_in(
    State(reader): State<SessionReader>,
    State(add): State<AddCheckIn>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<AddCheckInRequest>,
) -> Result<Response, ApiError> {
    let (viewer_role, outcome) = add.add(session_id, current.account_id, body).await?;
    let (status, summary) = match outcome {
        AddOutcome::Added => (
            StatusCode::CREATED,
            reader.session_summary(session_id, viewer_role).await?,
        ),
        AddOutcome::Duplicate => (
            StatusCode::OK,
            reader.session_summary(session_id, viewer_role).await?,
        ),
        AddOutcome::AlreadyCheckedIn(session) => (
            StatusCode::OK,
            reader
                .session_summary_from_row(&session, viewer_role)
                .await?,
        ),
    };
    Ok((status, Json(summary)).into_response())
}

/// Remove-a-check-in body: only the `expectedVersion` CAS; the entry id is in
/// the path.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveCheckInRequest {
    expected_version: u64,
}

/// Moderate-a-check-in body: `block` requests an account block
/// alongside the removal; `expectedVersion` is the CAS. The entry id is in the
/// path. The block target's account id is resolved SERVER-SIDE from the folded
/// roster — never client-supplied.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModerateCheckInRequest {
    block: bool,
    expected_version: u64,
}

/// `PUT /api/net-sessions/{id}/check-ins/{check_in_id}` — edits an
/// already-logged check-in; [`EditCheckIn`] holds the rules and their order.
/// Returns the folded summary.
async fn edit_check_in(
    State(reader): State<SessionReader>,
    State(edit): State<EditCheckIn>,
    ConsentedAccount(current): ConsentedAccount,
    Path((session_id, check_in_id)): Path<(Uuid, Uuid)>,
    AppJson(body): AppJson<EditCheckInRequest>,
) -> Result<Response, ApiError> {
    let viewer_role = edit
        .edit(session_id, check_in_id, current.account_id, body)
        .await?;
    let summary = reader.session_summary(session_id, viewer_role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// `DELETE /api/net-sessions/{id}/check-ins/{check_in_id}` — tombstones a
/// check-in. A staff operator (`EditCheckIn`) removes any entry; a participant
/// may remove ONLY their OWN self-entry. Same guard order as
/// [`EditCheckIn::edit`].
/// Emits `checkin.removed`, which the fold drops from the roster while the
/// append-only log retains the tombstone. Distinct from moderation, which
/// removes ANOTHER station under a higher gate.
async fn remove_check_in(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path((session_id, check_in_id)): Path<(Uuid, Uuid)>,
    AppJson(body): AppJson<RemoveCheckInRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::SelfCheckIn)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;

    let now = runtime.clock.now_epoch_millis();
    if let Some((holder_id, holder_callsign)) =
        live.session_locks.holder(session_id, check_in_id, now)
        && holder_id != current.account_id
    {
        return Err(ApiError::LockHeld(holder_callsign));
    }

    // A non-staff caller may remove ONLY their own self-entry; anything else,
    // or an absent entry, is a 403.
    if !role_has(viewer_role, Capability::EditCheckIn) {
        let events = live.session_events.events_since(session_id, 0).await?;
        let folded = replay(&events, 0);
        let owns = folded.roster.iter().any(|e| {
            e.check_in_id == check_in_id && owns_check_in(e.source, e.added_by, current.account_id)
        });
        if !owns {
            return Err(ApiError::Forbidden);
        }
    }

    let removed_event = match live
        .session_writes
        .remove_check_in(
            session_id,
            check_in_id,
            body.expected_version,
            Some(current.account_id),
            now,
        )
        .await?
    {
        EditCheckInOutcome::Applied(event) => event,
        EditCheckInOutcome::StaleVersion => return Err(ApiError::StaleVersion),
        EditCheckInOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        EditCheckInOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    };
    tracing::info!(
        account_id = %current.account_id,
        net_session_id = %session_id,
        "net session check-in removed"
    );

    // A removed entry's advisory lock is now meaningless — best-effort release +
    // broadcast so other consoles clear any editing indicator immediately.
    let session_locks = live.session_locks.clone();
    let hub = live.hub.clone();
    let actor = current.account_id;
    post_commit
        .after_commit(move |tail| async move {
            if session_locks.release(session_id, check_in_id, actor, now) {
                hub.publish_lock(
                    session_id,
                    crate::ws::hub::LockDelta {
                        check_in_id,
                        holder_callsign: None,
                        expires_at_millis: None,
                    },
                );
            }
            tail.publish_committed(session_id, std::slice::from_ref(&removed_event))
                .await;
        })
        .await?;
    let summary = reader.session_summary(session_id, viewer_role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// `POST /api/net-sessions/{id}/check-ins/{check_in_id}/moderate` — the NCS
/// disciplinary remove-and/or-block of a disruptive station. DISTINCT from the
/// `DELETE …/check-ins/{id}` correction remove: that is a Logger-floor logging
/// correction; THIS is a `Capability::Moderate` (NetControl floor) judgment
/// call. Both emit `checkin.removed`, under different gates.
///
/// Guard order preserves 404-before-403 (mirroring `remove_check_in`):
/// 1. `Moderate` (NetControl+) via [`SessionReader::authorize_session_role`] — 404 absent, 403
///    for a Logger/Relay/Participant, 401 unauth.
/// 2. `ensure_writable` — a closed/stalled session's roster is frozen (409).
/// 3. The adapter atomically removes the entry and, when `block == true` AND the
///    target is an account-bearing self entry, ALSO appends `station.blocked`
///    (all-or-nothing); an account-less block is refused 422 `nothing-to-block`
///    with NOTHING removed.
///
/// Moderation is an NCS OVERRIDE: it deliberately does NOT honor the advisory
/// soft-lock that `remove_check_in` checks — an NCS disciplining a disruptive
/// station must not be blocked by another operator's editing lease. Correctness is
/// still guaranteed by the version CAS: an operator mid-editing the removed row
/// simply gets `Missing`/`StaleVersion` on their next commit (the lock is
/// advisory only). On success: POST-COMMIT `publish_commit`
/// the `checkin.removed` AND (if present) the `station.blocked` deltas, then
/// return the folded summary.
async fn moderate_check_in(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path((session_id, check_in_id)): Path<(Uuid, Uuid)>,
    AppJson(body): AppJson<ModerateCheckInRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::Moderate)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;

    let now = runtime.clock.now_epoch_millis();
    let (removed_event, blocked_event) = match live
        .session_writes
        .moderate_check_in(
            session_id,
            check_in_id,
            body.block,
            body.expected_version,
            Some(current.account_id),
            now,
        )
        .await?
    {
        ModerateOutcome::Applied(applied) => (applied.removed, applied.blocked),
        ModerateOutcome::StaleVersion => return Err(ApiError::StaleVersion),
        ModerateOutcome::NothingToBlock => return Err(ApiError::NothingToBlock),
        ModerateOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        ModerateOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    };
    tracing::info!(
        account_id = %current.account_id,
        net_session_id = %session_id,
        blocked = blocked_event.is_some(),
        "net session check-in moderated"
    );

    // A removed entry's advisory lock is now meaningless — best-effort release +
    // broadcast so other consoles clear any editing indicator (mirrors
    // `remove_check_in`). The moderator never had to HOLD the lock to remove.
    // POST-COMMIT publish (the repo already committed the guarded appends): both
    // the removal and — when present — the block propagate live to all viewers.
    // The public wire redacts the block's account id (`public_payload`).
    let committed: Vec<SessionEvent> = std::iter::once(removed_event)
        .chain(blocked_event)
        .collect();
    let session_locks = live.session_locks.clone();
    let hub = live.hub.clone();
    post_commit
        .after_commit(move |tail| async move {
            if let Some((holder_id, _)) = session_locks.holder(session_id, check_in_id, now)
                && session_locks.release(session_id, check_in_id, holder_id, now)
            {
                hub.publish_lock(
                    session_id,
                    crate::ws::hub::LockDelta {
                        check_in_id,
                        holder_callsign: None,
                        expires_at_millis: None,
                    },
                );
            }
            tail.publish_committed(session_id, &committed).await;
        })
        .await?;

    let summary = reader.session_summary(session_id, viewer_role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}
