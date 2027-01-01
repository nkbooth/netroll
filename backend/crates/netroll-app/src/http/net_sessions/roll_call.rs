// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The roll call: the worked station, advance, back and rounds.

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use netroll_adapters::pg::session_events::outcome_from_wire;
use netroll_domain::authz::{Capability, Role};
use netroll_domain::ports::live::{RollCallOutcome, WorkedStationOutcome};
use netroll_domain::roll_call::{
    Advance, AdvanceOutcome, AdvanceShapeError, Back, RollCallCommand, RollCallRefusal,
};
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
        .route(
            "/api/net-sessions/{id}/worked-station",
            post(set_worked_station),
        )
        .route("/api/net-sessions/{id}/advance", post(advance))
        .route("/api/net-sessions/{id}/back", post(back))
        .route("/api/net-sessions/{id}/start-round", post(start_round))
}

/// Set-worked-station body: the cursor target, or `null` to clear it (complete
/// the current station).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkedStationRequest {
    #[serde(default)]
    check_in_id: Option<Uuid>,
    /// The roll-call commands' stale check, optional here so every existing
    /// caller keeps today's behaviour.
    #[serde(default)]
    expected_roll_seq: Option<u64>,
}

/// `POST /api/net-sessions/{id}/worked-station` — the NCS designates the single
/// station being worked, seen live by every viewer.
/// Requires `SetWorkedStation` (Owner/NCS; Logger/Relay/Participant → 403),
/// preserving 404-before-403. The guard order mirrors the reorder handler:
/// 1. `authorize_session(…, SetWorkedStation)` — 404 absent, 403 non-NCS, 401 unauth.
/// 2. `ensure_mutable` — a closed session's cursor is frozen (409).
/// 3. `set_worked_station` folds the log, rejects an off-roster target (404),
///    and appends `station.worked-set` atomically behind the live-gate.
///
/// On a real move: POST-COMMIT `publish_commit` the delta so every console (owner
/// and public) folds the same cursor, then return the folded summary. A no-op
/// (cursor already there) returns 200 with the current summary and no broadcast.
async fn set_worked_station(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<WorkedStationRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::SetWorkedStation)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;

    let now = runtime.clock.now_epoch_millis();
    match live
        .session_writes
        .set_worked_station(
            session_id,
            body.check_in_id,
            body.expected_roll_seq,
            Some(current.account_id),
            now,
        )
        .await?
    {
        WorkedStationOutcome::Set(event) => {
            tracing::info!(
                account_id = %current.account_id,
                net_session_id = %session_id,
                "net session worked station set"
            );
            // POST-COMMIT, notify-only. The redacted public serializer keeps only
            // checkInId, since the worked station IS public radio data.
            post_commit
                .publish_after_commit(session_id, vec![event])
                .await?;
        }
        // Cursor already where requested — no event, no broadcast.
        WorkedStationOutcome::NoOp => {}
        // A target not on the roster is refused with a 404 — a phantom cursor is
        // never recorded.
        WorkedStationOutcome::UnknownCheckIn => return Err(ApiError::NetSessionNotFound),
        WorkedStationOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        WorkedStationOutcome::Missing => return Err(ApiError::NetSessionNotFound),
        WorkedStationOutcome::StaleCursor => return Err(ApiError::StaleCursor),
    }

    let summary = reader.session_summary(session_id, viewer_role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// An outcome token an Advance records: the `station.outcome-set` vocabulary
/// minus `none`, which an Advance never writes.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum AdvanceOutcomeToken {
    Worked,
    NoAnswer,
}

/// Advance body. `from` and `to` absent or `null` both mean "none".
/// `expectedRollSeq` is required: a missing or `null` value is a serde
/// rejection, so a 400 distinct from any value.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdvanceRequest {
    outcome: AdvanceOutcomeToken,
    #[serde(default)]
    from: Option<Uuid>,
    #[serde(default)]
    to: Option<Uuid>,
    expected_roll_seq: u64,
}

/// The outcome a Back restores, in the stored payload's own pair form.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestoreRequest {
    outcome: String,
    attempts: u8,
}

/// Back body: the station to return to and the outcome it had before.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackRequest {
    to: Uuid,
    restore: RestoreRequest,
    expected_roll_seq: u64,
}

/// Start-round body: only the stale-check token.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartRoundRequest {
    expected_roll_seq: u64,
}

/// `POST /api/net-sessions/{id}/advance` — mark the station being left (if
/// any) and move the cursor on (or clear it), in one transaction.
/// A body serde refuses is a 400 before anything else (the extractor runs
/// first, as on every route). Then NCS-only (`SetWorkedStation`),
/// 404-before-403, then `ensure_writable`, then the `from`/`to` shape (400),
/// then the repo's stale and roster checks (409).
async fn advance(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<AdvanceRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::SetWorkedStation)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;
    let outcome = match body.outcome {
        AdvanceOutcomeToken::Worked => AdvanceOutcome::Worked,
        AdvanceOutcomeToken::NoAnswer => AdvanceOutcome::NoAnswer,
    };
    let command = Advance::new(outcome, body.from, body.to).map_err(|e| {
        ApiError::validation(match e {
            AdvanceShapeError::NothingToDo => "An advance needs one station to leave or move to.",
            AdvanceShapeError::SameStation => "An advance can't move to the station it leaves.",
        })
    })?;
    apply_roll_call(
        &reader,
        &live,
        &runtime,
        &post_commit,
        current.account_id,
        session_id,
        viewer_role,
        RollCallCommand::Advance(command),
        body.expected_roll_seq,
    )
    .await
}

/// `POST /api/net-sessions/{id}/back` — restore a station's outcome and put the
/// cursor back on it, in one transaction. Guards as [`advance`]; a `restore`
/// pair the stored codec would refuse is a 400 after the authorization.
async fn back(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<BackRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::SetWorkedStation)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;
    // The decoder itself validates, so no restored pair can be written that
    // replay would then refuse to read.
    let restore = outcome_from_wire(&body.restore.outcome, body.restore.attempts)
        .ok_or_else(|| ApiError::validation("That outcome can't be restored."))?;
    apply_roll_call(
        &reader,
        &live,
        &runtime,
        &post_commit,
        current.account_id,
        session_id,
        viewer_role,
        RollCallCommand::Back(Back {
            to: body.to,
            restore,
        }),
        body.expected_roll_seq,
    )
    .await
}

/// `POST /api/net-sessions/{id}/start-round` — start the next round. Guards as
/// [`advance`]; refused 409 `/errors/cursor-set` while a station is being
/// worked.
async fn start_round(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<StartRoundRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::SetWorkedStation)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;
    apply_roll_call(
        &reader,
        &live,
        &runtime,
        &post_commit,
        current.account_id,
        session_id,
        viewer_role,
        RollCallCommand::StartRound,
        body.expected_roll_seq,
    )
    .await
}

// The shared tail of the three roll-call handlers: run the command, publish
// what it appended post-commit in seq order, answer the owner summary.
#[expect(
    clippy::too_many_arguments,
    reason = "the shared tail of three handlers takes the parts each of them extracted"
)]
async fn apply_roll_call(
    reader: &SessionReader,
    live: &LiveState,
    runtime: &RuntimeState,
    post_commit: &PostCommit,
    account_id: Uuid,
    session_id: Uuid,
    viewer_role: Role,
    command: RollCallCommand,
    expected_roll_seq: u64,
) -> Result<Response, ApiError> {
    let now = runtime.clock.now_epoch_millis();
    match live
        .session_writes
        .roll_call(
            session_id,
            &command,
            expected_roll_seq,
            Some(account_id),
            now,
        )
        .await?
    {
        RollCallOutcome::Applied(events) => {
            tracing::info!(
                account_id = %account_id,
                net_session_id = %session_id,
                command = ?command,
                appended = events.len(),
                "net session roll call moved"
            );
            post_commit.publish_after_commit(session_id, events).await?;
        }
        RollCallOutcome::Refused(refusal) => return Err(roll_call_refusal(refusal)),
        RollCallOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        RollCallOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    }
    let summary = reader.session_summary(session_id, viewer_role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}

fn roll_call_refusal(refusal: RollCallRefusal) -> ApiError {
    match refusal {
        RollCallRefusal::StaleCursor => ApiError::StaleCursor,
        RollCallRefusal::StationGone => ApiError::StationGone,
        RollCallRefusal::CursorSet => ApiError::CursorSet,
        // Four billion rounds in one session: a 500, never a panic.
        RollCallRefusal::RoundLimit => ApiError::Internal("no further round can be numbered"),
    }
}
