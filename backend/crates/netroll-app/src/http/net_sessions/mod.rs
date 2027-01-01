// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Net-session HTTP surface: lifecycle, control handoff, check-in CRUD, roster
//! ordering, roles, export, and the account-less public read (no authz step
//! at all — the id in the URL is the capability). Every other handler
//! validates at the boundary and authorizes server-side, 404 before 403.
//! Every summary is folded from the event log, never assembled from columns.

mod access;
mod autofill;
mod check_ins;
mod export;
mod lifecycle;
mod locks;
mod reader;
mod reads;
mod refusals;
mod roles;
mod roll_call;
mod roster;
mod views;

use axum::Router;

use crate::state::AppState;

pub use crate::use_cases::edit_check_in::EDITABLE_CHECK_IN_FIELDS;
pub(crate) use autofill::resolve_check_in_autofill;
pub(crate) use reader::SessionReader;
pub(crate) use views::{PublicSessionView, SessionSummaryBody, public_view_from_row, summary_of};
#[cfg(test)]
pub(crate) use views::{build_public_view, build_summary};

/// The session-gated net-session routes, merged into the protected tree.
pub fn net_session_routes() -> Router<AppState> {
    Router::new()
        .merge(lifecycle::routes())
        .merge(check_ins::routes())
        .merge(locks::routes())
        .merge(roster::routes())
        .merge(roll_call::routes())
        .merge(export::routes())
        .merge(autofill::routes())
        .merge(roles::routes())
        .merge(reads::routes())
}

/// The PUBLIC, account-less net-session read routes. Merged into
/// `public_read_routes()` so they ride the read IP governor under
/// `api_router_ip_limited` and sit OUTSIDE `require_session` — NO session
/// cookie is consulted on any of them. Three routes, all redacted:
/// - `GET /api/net-sessions/{id}/live` — the redacted snapshot;
/// - `GET /api/net-sessions/{id}/live/events?since=` — the redacted catch-up;
/// - `GET /api/net-sessions/{id}/live/ws` — the public (redacted) WebSocket.
///
/// The literals (`live`, `live/events`, `live/ws`) are distinct from every owner
/// route (`{id}`, `close`, `frequency`, `check-ins`, `events`, `ws`), so there is
/// no matchit collision; the owner surfaces stay session-gated + owner-only,
/// untouched.
pub fn public_net_session_routes() -> Router<AppState> {
    reads::public_routes()
}
