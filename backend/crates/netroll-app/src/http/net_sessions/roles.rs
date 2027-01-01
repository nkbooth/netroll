// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Session role grants.

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, post};
use netroll_domain::audit::{AuditAction, AuditSubject, audit_entry};
use netroll_domain::authz::{Capability, Role, can_manage_role, role_has};
use netroll_domain::callsign::parse_callsign;
use netroll_domain::ports::live::RevokeOutcome;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::reader::SessionReader;
use crate::http::problem::ApiError;
use crate::http::{AppJson, rfc3339};
use crate::middleware::consent::ConsentedAccount;
use crate::state::{AppState, IdentityState, LiveState, RuntimeState};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/net-sessions/{id}/roles",
            post(grant_role).get(list_roles),
        )
        .route(
            "/api/net-sessions/{id}/roles/{account_id}",
            delete(revoke_role),
        )
}

/// One explicit role grant on the roles-list wire. `callsign` and `grantedBy`
/// are present-null when absent (a grantee without a reserved callsign; a
/// grantor whose account was later deleted). Ids + callsign only — never email.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RoleGrantBody {
    account_id: Uuid,
    callsign: Option<String>,
    role: Role,
    granted_by: Option<Uuid>,
    granted_at: String,
}

/// `GET /api/net-sessions/{id}/roles` — lists the EXPLICIT role grants on a
/// session. Requires `ManageRoles`, the SAME gate as grant/revoke: only a
/// role-manager needs to audit who holds a grant. The owner is derived, never
/// stored, so the list is the granted staff tiers only. NOT on the public
/// router. Ids + callsign only, never email.
async fn list_roles(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
) -> Result<Json<Vec<RoleGrantBody>>, ApiError> {
    let (_session, _role) = reader
        .authorize_session_role(session_id, current, Capability::ManageRoles)
        .await?;
    let grants = live.net_session_roles.list_grants(session_id).await?;
    let body: Vec<RoleGrantBody> = grants
        .into_iter()
        .map(|g| RoleGrantBody {
            account_id: g.account_id,
            callsign: g.callsign,
            role: g.role,
            granted_by: g.granted_by,
            granted_at: rfc3339(g.granted_at_millis),
        })
        .collect();
    // Ids only — never callsign/email in the log line.
    tracing::info!(
        net_session_id = %session_id,
        account_id = %current.account_id,
        "session roles listed"
    );
    Ok(Json(body))
}

/// Grant-a-role body: the target station's callsign (the ham-facing identifier,
/// mirroring `add_owner_handler`) and the role to grant as its lowercase-kebab
/// wire token.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrantRoleRequest {
    callsign: String,
    role: String,
}

/// The granted-role response body: the resolved target account id and the role
/// now in effect.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GrantedRoleBody {
    account_id: Uuid,
    role: Role,
}

/// `POST /api/net-sessions/{id}/roles` — grants a per-net role to an account by
/// callsign. Requires the `ManageRoles` capability
/// (Owner/NCS reach it; Logger/Relay/Participant → 403) AND the object-level
/// ceiling `can_manage_role(actor_role, requested)` — an actor may only grant a
/// role STRICTLY below its own rank, so an NCS granting `net-control`/`owner`
/// is refused, and `owner` is never grantable through this surface (owner-set
/// changes go through the owner endpoints). The target is resolved by
/// callsign with the `deleted_at` → 404 guard (mirroring `add_owner_handler`).
/// Upserts on the `(session, account)` key, recording `granted_by`. Returns 200
/// + `{ accountId, role }`.
///
/// A target already IN the definition's owner set is also refused (403): a
/// session-scoped grant to a current owner would be silently inert
/// ([`resolve_role`](crate::use_cases::session_access::resolve_role) checks Owner first), and the row would persist,
/// dormant, until the target is later removed as owner — at which point it
/// would reactivate as a live, un-re-vetted staff grant nobody necessarily
/// remembers making. Refusing at write time closes off that path entirely.
async fn grant_role(
    State(reader): State<SessionReader>,
    State(identity): State<IdentityState>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppJson(body): AppJson<GrantRoleRequest>,
) -> Result<Json<GrantedRoleBody>, ApiError> {
    // ManageRoles gate over the acting account's resolved role (404-before-403).
    // `session` is bound (not `_session`) because the audit append below needs
    // its `definition_id` as the row's net context.
    let (session, actor_role, owner_account_ids) =
        reader.load_session_role(session_id, current).await?;
    if !role_has(actor_role, Capability::ManageRoles) {
        return Err(ApiError::Forbidden);
    }

    // Unknown role token → 400; the deny reason for the ceiling below is a
    // generic 403.
    let requested: Role = body
        .role
        .parse()
        .map_err(|e: netroll_domain::authz::RoleParseError| ApiError::RoleInvalid(e.to_string()))?;

    // Object-level ceiling: strictly above the granted role. This is the
    // single place `owner` is refused via the session surface — no role
    // outranks Owner, so `can_manage_role(_, Owner)` is always false.
    if !can_manage_role(actor_role, requested) {
        return Err(ApiError::Forbidden);
    }

    let callsign =
        parse_callsign(&body.callsign).map_err(|e| ApiError::CallsignInvalid(e.to_string()))?;
    let target = identity
        .accounts
        .find_by_callsign(callsign.as_str())
        .await?
        .ok_or(ApiError::OwnerNotFound)?;
    // A departing account (soft-deleted, callsign not yet freed) is treated as
    // absent — the same call `add_owner_handler` makes: never hand a role to
    // an account on its way out.
    if target.deleted_at_millis.is_some() {
        return Err(ApiError::OwnerNotFound);
    }
    // See the doc comment above: a current owner is never a valid grant
    // target through this surface.
    if owner_account_ids.contains(&target.id) {
        return Err(ApiError::Forbidden);
    }

    // Actor = the granter, target = the grantee account. Metadata carries the
    // role kebab verb + the session uuid, both non-PII; NEVER the target's
    // callsign/email. Written in the grant's transaction.
    let granted_at = runtime.clock.now_epoch_millis();
    let audit = audit_entry(
        current.account_id,
        AuditAction::RoleGranted.as_str(),
        // Target = the grantee ACCOUNT (what was acted on); context = the
        // session and its net (where it happened). Both are recorded so the
        // admin object-filter reaches this row from either direction.
        AuditSubject::account_in_session(target.id, session_id, session.definition_id),
        Some(serde_json::json!({ "role": requested.as_str(), "netSessionId": session_id })),
    );
    live.net_session_roles
        .grant_audited(
            session_id,
            target.id,
            requested,
            current.account_id,
            granted_at,
            Some(audit),
        )
        .await?;
    // Ids only — never callsign/email.
    tracing::info!(
        net_session_id = %session_id,
        account_id = %current.account_id,
        target_account_id = %target.id,
        "session role granted"
    );
    Ok(Json(GrantedRoleBody {
        account_id: target.id,
        role: requested,
    }))
}

/// `DELETE /api/net-sessions/{id}/roles/{account_id}` — revokes a per-net role
/// Requires the `ManageRoles` capability AND
/// `can_manage_role(actor_role, existing_target_role)` — an actor may only
/// revoke a role it could have granted (revoking a peer/superior → 403). A
/// `(session, account)` pair with no grant → 404 `/errors/role-grant-not-found`
/// (symmetric with `remove_owner`, so a caller can't silently believe a revoke
/// landed). Returns 204.
///
/// The delete is a compare-and-delete against the exact `existing` role just
/// read (`revoke_if_role`), not an unconditional delete by id: without it,
/// a concurrent `grant` could upgrade the target's role between the
/// `can_manage_role` check and the delete, and an unconditional delete would
/// remove whatever is present at that later moment — including a role the
/// actor was never authorized to touch. A mismatch
/// reports the same `RoleGrantNotFound` a sequential double-revoke gets.
async fn revoke_role(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    ConsentedAccount(current): ConsentedAccount,
    Path((session_id, account_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    // `session` is bound (not `_session`) because the audit append below needs
    // its `definition_id` as the row's net context.
    let (session, actor_role, _owner_account_ids) =
        reader.load_session_role(session_id, current).await?;
    if !role_has(actor_role, Capability::ManageRoles) {
        return Err(ApiError::Forbidden);
    }

    // The role must exist to be revoked (404), and the actor must outrank it
    // (403). Owner is never stored here, so an attempt to "revoke" an owner's
    // authority resolves to no grant → 404, never a 200.
    let existing = live
        .net_session_roles
        .find_role(session_id, account_id)
        .await?
        .ok_or(ApiError::RoleGrantNotFound)?;
    if !can_manage_role(actor_role, existing) {
        return Err(ApiError::Forbidden);
    }

    // MUST be written with the revoke, in its transaction: the revoke DELETEs
    // the row, so `granted_by` cannot later reconstruct who revoked. Metadata
    // carries the removed role verb + the session uuid; no PII. Written only
    // when a grant was removed.
    let revoked_at = runtime.clock.now_epoch_millis();
    let audit = audit_entry(
        current.account_id,
        AuditAction::RoleRevoked.as_str(),
        // See grant_role: target = the account, context = where it happened.
        AuditSubject::account_in_session(account_id, session_id, session.definition_id),
        Some(serde_json::json!({ "role": existing.as_str(), "netSessionId": session_id })),
    );
    match live
        .net_session_roles
        .revoke_if_role_audited(session_id, account_id, existing, revoked_at, Some(audit))
        .await?
    {
        RevokeOutcome::Revoked => {}
        // Raced to already-revoked OR to a DIFFERENT role between the lookup
        // and here — the same 404 a sequential double-revoke gets; the
        // actor's authorization decision no longer applies to whatever is (or
        // isn't) there now.
        RevokeOutcome::NotAMember => return Err(ApiError::RoleGrantNotFound),
    }
    // Ids only.
    tracing::info!(
        net_session_id = %session_id,
        account_id = %current.account_id,
        target_account_id = %account_id,
        "session role revoked"
    );
    Ok(StatusCode::NO_CONTENT.into_response())
}
