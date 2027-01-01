// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The session as a whole: start, close, control, frequency and net note.

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};
use netroll_domain::audit::{AuditAction, AuditSubject, audit_entry};
use netroll_domain::authz::{Capability, Role, can_manage_definition, rank};
use netroll_domain::event::{SessionEvent, SessionEventBody};
use netroll_domain::net::validation::{FrequencyError, parse_frequency_hz};
use netroll_domain::ports::live::{
    ChangeFrequencyOutcome, ClaimControlOutcome, CloseOutcome, HandoffOutcome, NoteOutcome,
    StartOutcome,
};
use netroll_domain::session_sm;
use netroll_domain::session_sm::{ControlTransitionError, SessionTransitionError};
use serde::Deserialize;
use uuid::Uuid;

use super::reader::SessionReader;
use crate::delivery::DeliveryService;
use crate::http::AppJson;
use crate::http::problem::ApiError;
use crate::middleware::consent::ConsentedAccount;
use crate::post_commit::PostCommit;
use crate::state::{AppState, LiveState, NetsState, RuntimeState};
use crate::use_cases::check_in_fields::parse_edit_note;
use crate::use_cases::session_access::resolve_role;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/net-sessions", post(start_session))
        .route("/api/net-sessions/{id}/close", post(close_session))
        .route("/api/net-sessions/{id}/handoff", post(hand_off_control))
        .route("/api/net-sessions/{id}/claim-control", post(claim_control))
        .route("/api/net-sessions/{id}/frequency", post(change_frequency))
        .route("/api/net-sessions/{id}/net-note", put(set_net_note))
}

/// Start-a-session body: the definition to spawn from.
///
/// There is no `operatingFrequency`: a net has a set of ways to reach it, each
/// with its own frequency or none, so the session freezes the definition's
/// connection set instead and a mid-session move names the connection it moves.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartSessionRequest {
    definition_id: Uuid,
}

/// Change-frequency body: WHICH connection moved, and its new frequency as a
/// decimal-MHz string. `connectionId` is required: a net with three ways to
/// reach it has three frequencies, and "the session's frequency" names none.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangeFrequencyRequest {
    connection_id: Uuid,
    operating_frequency: String,
}

/// `POST /api/net-sessions` — starts a session. Owner-only over the
/// definition's owner set; an archived definition is refused as absent. The
/// pre-flight archive check is a fast path only: `NetSessionStore::start_audited`
/// re-verifies atomically, composes the row and the first `session.started` in
/// one transaction, and refuses a second concurrently-live
/// session for the same definition through the partial unique index. Returns
/// 201 + the folded summary.
async fn start_session(
    State(reader): State<SessionReader>,
    State(nets): State<NetsState>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    AppJson(body): AppJson<StartSessionRequest>,
) -> Result<Response, ApiError> {
    // Before the handler's first read: once the request is authenticated and
    // its body parsed, every start spends a cell, a refused, forbidden,
    // already-live or failed one included, so the limit also bounds probing of
    // other accounts' nets.
    if let Err(retry_after_secs) = live
        .session_start_limiter
        .check(&current.account_id.to_string())
    {
        return Err(ApiError::RateLimited { retry_after_secs });
    }
    let def = nets
        .net_definitions
        .find_by_id(body.definition_id)
        .await?
        .ok_or(ApiError::NetDefinitionNotFound)?;
    // An archived net has left discovery and must not spawn new runs; it is
    // refused with the same 404 as a missing net. Fast path only: the repo
    // re-verifies inside the INSERT's own transaction.
    if def.archived_at_millis.is_some() {
        return Err(ApiError::NetDefinitionNotFound);
    }
    if !can_manage_definition(&def.owner_account_ids, current.account_id) {
        return Err(ApiError::Forbidden);
    }

    // A fresh session is Scheduled by construction, so the start transition is
    // always legal and `session_sm::start` is not consulted; the one-live-per-
    // definition invariant is enforced at the DB layer, which reuses
    // `AlreadyLive`'s 409 slug.
    let now = runtime.clock.now_epoch_millis();
    let ncs_callsign = reader.control_callsign(current.account_id).await?;
    let row = match live
        .net_sessions
        .start_audited(&def, current.account_id, ncs_callsign.as_ref(), now)
        .await?
    {
        StartOutcome::Started(row) => row,
        StartOutcome::DefinitionArchived => return Err(ApiError::NetDefinitionNotFound),
        StartOutcome::AlreadyLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyLive,
            ));
        }
    };
    // Ids only — never the definition's geography or the operator email.
    tracing::info!(
        account_id = %current.account_id,
        net_session_id = %row.id,
        net_definition_id = %def.id,
        "net session started"
    );

    // Publish strictly POST-COMMIT and BEFORE the summary fold. The broadcast is
    // notify-only, so a rolled-back start is never published and a client that
    // misses it recovers from Postgres; the fold is a separate, fallible read
    // whose transient error must not `?`-propagate past an already-committed
    // event. Every envelope field is an input already in hand, so nothing here
    // can drift from what was persisted. The publisher's `SessionHub::publish` is the
    // one seam a multi-process deployment swaps for a Valkey PUBLISH.
    let started_event = SessionEvent {
        seq: row.last_seq as u64,
        actor_id: Some(current.account_id),
        at: now,
        body: SessionEventBody::SessionStarted {
            definition_id: def.id,
            definition_version: row.definition_version,
            // As persisted. No subscriber can know this session's id yet, so this
            // is for the envelope's own truth, not for any reader.
            ncs_callsign: ncs_callsign.clone(),
        },
    };
    post_commit
        .publish_after_commit(row.id, vec![started_event])
        .await?;

    // The starter is always an owner of the definition (checked above).
    let summary = reader.session_summary_from_row(&row, Role::Owner).await?;

    Ok((StatusCode::CREATED, Json(summary)).into_response())
}

/// Voluntary-handoff body: the account id of the qualified target.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoffRequest {
    target_account_id: Uuid,
}

/// Maps a control-machine typed refusal to its HTTP problem:
/// `NotActiveNcs` → 403 (only the active NCS may hand off); `NotStalled` → 409
/// `control-not-stalled`; the lifecycle refusals reuse the shipped
/// `SessionTransition` 409 slugs; `AlreadyStalled` (sweep-internal) → the same.
fn control_error_to_api(err: ControlTransitionError) -> ApiError {
    match err {
        ControlTransitionError::NotActiveNcs => ApiError::Forbidden,
        ControlTransitionError::NotStalled => ApiError::ControlNotStalled,
        ControlTransitionError::NotYetLive => {
            ApiError::SessionTransition(SessionTransitionError::NotYetLive)
        }
        ControlTransitionError::AlreadyClosed | ControlTransitionError::AlreadyStalled => {
            ApiError::SessionTransition(SessionTransitionError::AlreadyClosed)
        }
    }
}

/// Resolves an ARBITRARY account's effective role on a session: the
/// target-qualification check for a voluntary handoff.
async fn resolve_account_role(
    live: &LiveState,
    session_id: Uuid,
    owner_account_ids: &[Uuid],
    target: Uuid,
) -> Result<Role, ApiError> {
    let granted = live.net_session_roles.find_role(session_id, target).await?;
    Ok(resolve_role(owner_account_ids, granted, target))
}

/// `POST /api/net-sessions/{id}/handoff` — VOLUNTARY handoff on a healthy
/// session. The CURRENT active NCS transfers control to a NetControl-tier
/// target; the live stream continues uninterrupted. A non-active-NCS caller →
/// 403; a target below the tier → 422 `handoff-target-unqualified`. Both handoff
/// paths mint the SAME `control.handed-off` event. A malformed body is a 400
/// problem+json via `AppJson`, like every other endpoint.
#[expect(
    clippy::too_many_arguments,
    reason = "each extractor names one part the handler reads"
)]
async fn hand_off_control(
    State(reader): State<SessionReader>,
    State(nets): State<NetsState>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<HandoffRequest>,
) -> Result<Response, ApiError> {
    // Running the session is the floor to hand it off — RunSession (Owner/NCS).
    let (session, role) = reader
        .authorize_session_role(session_id, current, Capability::RunSession)
        .await?;

    // Fast-path guard: only the current active NCS may voluntarily hand off a
    // HEALTHY (active, live) session. The guarded write re-verifies atomically.
    let transition = session_sm::hand_off(
        session.lifecycle,
        session.control_state,
        session.active_ncs_account_id,
        current.account_id,
        &*runtime.clock,
    )
    .map_err(control_error_to_api)?;

    // A caller reaches this fast path only as the current active NCS, so a
    // self-target hands off to no one and would mint an inert
    // `control.handed-off` event. No-op success instead.
    if body.target_account_id == current.account_id {
        let summary = reader.session_summary_from_row(&session, role).await?;
        return Ok((StatusCode::OK, Json(summary)).into_response());
    }

    // The target must hold a qualified NetControl-tier role on this session.
    let def = nets
        .net_definitions
        .find_by_id(session.definition_id)
        .await?
        .ok_or(ApiError::NetSessionNotFound)?;
    let target_role = resolve_account_role(
        &live,
        session_id,
        &def.owner_account_ids,
        body.target_account_id,
    )
    .await?;
    if rank(target_role) < rank(Role::NetControl) {
        return Err(ApiError::HandoffTargetUnqualified);
    }

    let event = match live
        .net_sessions
        .hand_off(
            session_id,
            current.account_id,
            body.target_account_id,
            reader
                .control_callsign(body.target_account_id)
                .await?
                .as_ref(),
            transition.at,
        )
        .await?
    {
        HandoffOutcome::HandedOff(event) => event,
        // Lost the race (a stall or a competing handoff slipped in between the
        // pre-check and this write): the pre-check passed but the guard didn't.
        HandoffOutcome::NotApplicable => return Err(ApiError::ControlNotStalled),
        HandoffOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    };

    // POST-COMMIT publish the control.handed-off delta, then return the summary.
    post_commit
        .publish_after_commit(session_id, vec![event])
        .await?;
    let summary = reader.session_summary_from_row(&session, role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// `POST /api/net-sessions/{id}/claim-control` — INVOLUNTARY claim of a STALLED
/// session. Authorized for a caller holding the
/// `ClaimControl` capability (Owner/NetControl/Logger — the deliberately-lower
/// Logger-floor rescue capability); the claimer becomes the new active NCS and
/// the net returns to `active`. A claim on a NON-stalled session → 409
/// `control-not-stalled`; a Relay/Participant → 403. No body — the claimer IS the
/// target. Both handoff paths mint the SAME `control.handed-off` event.
async fn claim_control(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    // The Logger-floor rescue capability gate (404-before-403).
    let (session, role) = reader
        .authorize_session_role(session_id, current, Capability::ClaimControl)
        .await?;

    // Fast-path guard: a claim is legal ONLY while the session is stalled.
    let transition =
        session_sm::claim_control(session.lifecycle, session.control_state, &*runtime.clock)
            .map_err(control_error_to_api)?;

    let event = match live
        .net_sessions
        .claim_control(
            session_id,
            current.account_id,
            reader.control_callsign(current.account_id).await?.as_ref(),
            transition.at,
        )
        .await?
    {
        ClaimControlOutcome::Claimed(event) => event,
        // Lost the race (resumed or claimed by another between pre-check and write).
        ClaimControlOutcome::NotStalled => return Err(ApiError::ControlNotStalled),
        ClaimControlOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    };

    post_commit
        .publish_after_commit(session_id, vec![event])
        .await?;
    let summary = reader.session_summary_from_row(&session, role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// `POST /api/net-sessions/{id}/close` — closes a live session. Requires
/// `RunSession`. `session_sm::close` is a fast-path pre-check mapping to a 409
/// per variant; the authority is the repo's guarded UPDATE, which re-verifies
/// `lifecycle = 'live'` in the same transaction as the `session.closed` append,
/// so of two concurrent closes only one wins and the loser's
/// `CloseOutcome::NotLive` maps to the same `AlreadyClosed` 409 with no phantom
/// event. Returns 200 + the folded summary.
async fn close_session(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(deliveries): State<DeliveryService>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::RunSession)
        .await?;

    // Fast-path legality pre-check against an unlocked read; the guarded write
    // in `NetSessionStore::close_audited` below is the authority.
    let transition = session_sm::close(session.lifecycle, &*runtime.clock)?;

    // `SystemClock` is wall-clock time, not monotonic: an NTP step between the
    // start and close requests can run it backward. Clamp rather than refuse,
    // so the folded `closed_at >= started_at` invariant holds and an owner is
    // never stranded unable to end their own net over a clock blip.
    let closed_at = match session.started_at_millis {
        Some(started) => transition.at.max(started),
        None => transition.at,
    };

    // OPERATOR closes only, written at the clamped close instant in the
    // close's transaction, so the row and the `session.closed` event agree on
    // when it happened. The presence-monitor's abandoned-session auto-close is
    // actorless (it calls the unaudited `NetSessionStore::close`) and stays tracing-only, because
    // `audit_log.actor_account_id` is NOT NULL. The admin UI surfaces that gap
    // explicitly rather than letting a missing close read as "still open".
    let audit = audit_entry(
        current.account_id,
        AuditAction::SessionClosed.as_str(),
        AuditSubject::session(session_id, session.definition_id),
        None,
    );
    let closed_event = match live
        .net_sessions
        .close_audited(session_id, closed_at, Some(current.account_id), Some(audit))
        .await?
    {
        CloseOutcome::Closed(event) => event,
        // Lost the check-then-act race against a concurrent close (or a
        // second request racing this one): same 409 a sequential double-close
        // already gets, but no event was appended for this request.
        CloseOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        // Vanished between the ownership load above and this write — treat
        // exactly like any other raced-to-deleted lookup.
        CloseOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    };
    tracing::info!(
        account_id = %current.account_id,
        net_session_id = %session_id,
        net_definition_id = %session.definition_id,
        "net session closed"
    );
    post_commit
        .after_commit(move |tail| async move {
            // POST-COMMIT, notify-only, and BEFORE the summary fold for the reason
            // `start_session` states. `closed_event` is the event `close()`
            // actually appended, so it cannot drift from the persisted row.
            tail.publish_committed(session_id, std::slice::from_ref(&closed_event))
                .await;

            // Fire-and-forget on-close delivery, reached ONLY on the Closed arm.
            // The JoinHandle is DROPPED so a slow SMTP/webhook can never stall
            // this response; delivery-off nets are a no-op inside the deliverer.
            deliveries.spawn_for_closed_session(session_id);
        })
        .await?;

    let summary = reader.session_summary(session_id, viewer_role).await?;

    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// `POST /api/net-sessions/{id}/frequency` — moves one connection of a live
/// session. Requires `RunSession`. `ensure_writable` is a fast-path pre-check
/// mapping to the precise 409 slug; the authority is the repo's
/// `AND lifecycle = 'live'` guarded UPDATE in the same transaction as the
/// `frequency.changed` append, so a session closing between the two still
/// refuses the change with no phantom event. Returns 200 + the folded summary.
async fn change_frequency(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<ChangeFrequencyRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::RunSession)
        .await?;

    // Fast-path pre-check; the guarded write below is the authority.
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;

    let operating_frequency_hz = parse_frequency_hz(&body.operating_frequency)
        .map_err(|e| ApiError::validation(operating_frequency_message(e)))?;

    let now = runtime.clock.now_epoch_millis();
    let changed_event = match live
        .session_writes
        .change_frequency(
            session_id,
            body.connection_id,
            operating_frequency_hz,
            Some(current.account_id),
            now,
        )
        .await?
    {
        ChangeFrequencyOutcome::Changed(event) => event,
        // Not a connection this session froze at start; appending anyway would
        // write a frequency no surface renders.
        ChangeFrequencyOutcome::ConnectionUnknown => {
            return Err(ApiError::NetConnectionNotFound);
        }
        // The connection IS on the session and is reached by NAME — an
        // EchoLink node, a DMR talkgroup. 404 would be false (it exists) and
        // 409 would be false (nothing conflicts): the request is well formed
        // and the operation does not apply, which is a 422.
        ChangeFrequencyOutcome::ConnectionCarriesNoFrequency => {
            return Err(ApiError::ConnectionCarriesNoFrequency);
        }
        // Lost the check-then-act race against a concurrent close: the same 409
        // a sequential change on a closed session already gets, but no event
        // was appended for this request.
        ChangeFrequencyOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        // Vanished between the ownership load above and this write — treat
        // exactly like any other raced-to-deleted lookup.
        ChangeFrequencyOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    };
    // Ids only — never the definition's geography or the operator email.
    tracing::info!(
        account_id = %current.account_id,
        net_session_id = %session_id,
        net_definition_id = %session.definition_id,
        "net session frequency changed"
    );

    // POST-COMMIT, notify-only, BEFORE the summary fold; see `start_session`.
    post_commit
        .publish_after_commit(session_id, vec![changed_event])
        .await?;

    let summary = reader.session_summary(session_id, viewer_role).await?;

    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// Whole-request validation copy for a bad operating frequency.
///
/// `parse_frequency_hz` classifies five distinct faults and both call sites used
/// to discard all five with `.map_err(|_| …)`, answering by reciting the rule
/// rather than naming what was wrong. The frequency field has no
/// per-input error slot on the live-session surface, so this is a sentence.
fn operating_frequency_message(error: FrequencyError) -> &'static str {
    match error {
        FrequencyError::Empty => {
            "The operating frequency is missing — enter it in MHz and try again."
        }
        FrequencyError::NotNumeric => {
            "The operating frequency needs to be a number of MHz, like 14.230 — correct it and try again."
        }
        FrequencyError::Negative => {
            "The operating frequency cannot be negative — correct it and try again."
        }
        FrequencyError::OutOfRange => {
            "The operating frequency is outside the amateur bands — correct it and try again."
        }
        FrequencyError::TooPrecise => {
            "The operating frequency is finer than one hertz — round it and try again."
        }
    }
}

/// Set-net-note body: the net-level note, or `null`/blank to clear it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NetNoteRequest {
    #[serde(default)]
    note: Option<String>,
}

/// `PUT /api/net-sessions/{id}/net-note` — a staff operator sets the net-level
/// note. Requires `AnnotateSession` (Owner/NCS/Logger;
/// Relay/Participant → 403), preserving 404-before-403. The guard order mirrors
/// the reorder handler: authorize → `ensure_mutable` → validate → append. An
/// over-bound note is a 400 `/errors/note-invalid`. The note TEXT never crosses
/// the public wire (its public payload is `{}`).
async fn set_net_note(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    State(post_commit): State<PostCommit>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<NetNoteRequest>,
) -> Result<Response, ApiError> {
    let (session, viewer_role) = reader
        .authorize_session_role(session_id, current, Capability::AnnotateSession)
        .await?;
    session_sm::ensure_writable(session.lifecycle, session.control_state)?;

    // Blank/absent → None (clears the note); an over-bound note is a 400.
    let note = parse_edit_note(body.note.as_deref())?;

    let now = runtime.clock.now_epoch_millis();
    match live
        .session_writes
        .set_net_note(session_id, note, Some(current.account_id), now)
        .await?
    {
        NoteOutcome::Set(event) => {
            tracing::info!(
                account_id = %current.account_id,
                net_session_id = %session_id,
                "net session note set"
            );
            // POST-COMMIT publish; the public serializer redacts the note text to
            // an empty payload (see `public_payload`).
            post_commit
                .publish_after_commit(session_id, vec![event])
                .await?;
        }
        NoteOutcome::NoOp => {}
        NoteOutcome::NotLive => {
            return Err(ApiError::SessionTransition(
                SessionTransitionError::AlreadyClosed,
            ));
        }
        NoteOutcome::Missing => return Err(ApiError::NetSessionNotFound),
    }

    let summary = reader.session_summary(session_id, viewer_role).await?;
    Ok((StatusCode::OK, Json(summary)).into_response())
}
