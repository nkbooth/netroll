// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! HTTP surface: resource-shaped, kebab-case auth endpoints.
//!
//! Handlers stay thin — verdicts and linking decisions come from
//! `netroll_domain::auth`; storage and mail go through adapters.

pub mod abuse_reports;
pub mod account_export;
pub mod admin;
pub mod avatar;
pub mod bounds;
pub mod check_in_history;
pub mod client_ip;
pub mod discovery;
mod extract;
pub mod favorites;
pub mod health;
pub mod net_definitions;
pub mod net_sessions;
pub mod problem;
pub mod rate_limit;
pub(crate) mod tokens;

use axum::extract::{Extension, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use extract::AppJson;
use netroll_adapters::mail::is_deliverable_address;
use netroll_domain::audit::{AuditAction, AuditSubject, audit_entry};
use netroll_domain::auth::{
    ConsumptionOutcome, EmailControlProof, MAGIC_LINK_TTL_MILLIS, MagicLinkVerdict,
    SESSION_ABSOLUTE_MILLIS, email_change_verdict, magic_link_verdict, normalize_email,
    on_magic_link_consumed,
};
use netroll_domain::avatar::{is_owned_avatar_path, is_stored_avatar_path};
use netroll_domain::bot_mitigation::BotVerdict;
use netroll_domain::callsign::parse_callsign;
use netroll_domain::consent::{
    CURRENT_TERMS_VERSION, ConsentVerdict, consent_verdict, record_consent,
};
use netroll_domain::deletion::{DELETION_GRACE_MILLIS, DeletionVerdict, deletion_verdict};
use netroll_domain::model::account::{Account, ProfileFields};
use netroll_domain::ports::identity::{ConfirmEmailChangeOutcome, SetCallsignOutcome};
use netroll_domain::ports::storage::{StorageError, StorageFault};
use netroll_domain::profile::{
    ProfileError, describe_illegal_character, gravatar_url, parse_avatar_url, parse_display_name,
    parse_grid, parse_location,
};
use netroll_domain::qrz::{CipherError, QrzCredentials, parse_qrz_password, parse_qrz_username};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::consent::ConsentedAccount;
use crate::middleware::session::{CurrentAccount, require_session};
use crate::state::{AppState, DeliveryState, IdentityState, LookupState, NetsState, RuntimeState};
pub(crate) use extract::{AppQuery, AppStrictQuery, LenientQuery, QueryKeyPolicy, StrictQuery};
use problem::ApiError;

/// Name of the session cookie; the `__Host-` prefix pins Secure + Path=/ +
/// no Domain in the browser itself.
pub(crate) const SESSION_COOKIE: &str = "__Host-netroll-session";

/// Builds the `/api` route tree. Magic-link endpoints are public; account and
/// session-management endpoints sit behind the session middleware.
///
/// NO governors, so their key extractor, which 500s when it cannot decide a
/// client IP, is never invoked. This is the router a caller drives without wiring one up.
pub fn api_router(state: AppState) -> Router {
    compose_router(auth_routes(), public_read_routes(), state)
}

/// [`api_router`] with the IP governors layered: a blunt 10/min/IP limit on the
/// public auth routes and a more generous one on the public reads. Requires
/// serving with `into_make_service_with_connect_info::<SocketAddr>()`, or the
/// peer IP is not extractable. Both governors key on the client IP as judged
/// against the state's `TRUSTED_PROXIES`.
pub fn api_router_ip_limited(state: AppState) -> Router {
    let proxies = state.runtime.trusted_proxies.clone();
    compose_router(
        auth_routes().layer(rate_limit::ip_governor_layer(proxies.clone())),
        public_read_routes().layer(rate_limit::read_ip_governor_layer(proxies)),
        state,
    )
}

fn auth_routes() -> Router<AppState> {
    Router::new()
        .route("/api/magic-links", post(create_magic_link))
        .route("/api/sessions", post(create_session))
        // Token-scoped and public: the confirmation link opens from the NEW
        // mailbox, possibly on a device with no session cookie, so the token is
        // the credential exactly as sign-in treats its link.
        .route("/api/email-changes", post(confirm_email_change))
}

/// The public, unauthenticated reads: the by-token permalink with its bare
/// "no token" 404 paths, and the discovery landing. The caller decides whether
/// to govern them.
fn public_read_routes() -> Router<AppState> {
    net_definitions::public_net_routes()
        .merge(discovery::discovery_routes())
        // The account-less live read and WS, joined here so they ride the read
        // governor and stay OUTSIDE `require_session`.
        .merge(net_sessions::public_net_session_routes())
        // Form-token issue: public, ungated, stateless.
        .merge(Router::new().route("/api/form-tokens", get(issue_form_token_handler)))
        // Read by every visitor on first paint, so it lives with the public
        // reads rather than behind a session.
        .merge(Router::new().route("/api/app-config", get(app_config_handler)))
        // An unauthenticated write on a public surface, hardened in-handler by
        // the bot-mitigation gate and an IP-keyed limiter.
        .merge(abuse_reports::public_abuse_report_routes())
}

/// Response of `GET /api/app-config`: the public instance settings.
///
/// Every field is `null` on a default instance, which is what the client reads
/// as "this integration is off". PUBLIC by construction — no secret may be
/// added here.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppConfigBody {
    plausible_domain: Option<String>,
    plausible_script_host: Option<String>,
    kofi_username: Option<String>,
}

/// `GET /api/app-config` — reports which optional integrations this instance
/// opted into.
///
/// A RUNTIME read rather than build-time constants: the published image is
/// built once and run by self-hosters who cannot rebuild the SPA, so baking
/// `VITE_*` values in would make these operator-only settings.
async fn app_config_handler(State(runtime): State<RuntimeState>) -> Json<AppConfigBody> {
    Json(AppConfigBody {
        plausible_domain: runtime.app_config.plausible_domain.clone(),
        plausible_script_host: runtime.app_config.plausible_script_host.clone(),
        kofi_username: runtime.app_config.kofi_username.clone(),
    })
}

/// Response of `GET /api/form-tokens`: the signed form token to attach on the
/// next submit, or `null` when bot mitigation is disabled on this instance.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FormTokenBody {
    form_token: Option<String>,
}

/// `GET /api/form-tokens` — issues a bot-mitigation form token.
///
/// Public, ungated, and stateless (no DB): the client fetches one when the
/// signup or net-creation form renders and attaches it on submit. When
/// mitigation is disabled the token is `null`, so the client transparently
/// sends nothing and the endpoints behave exactly as before. Carries no
/// user data.
async fn issue_form_token_handler(State(runtime): State<RuntimeState>) -> Json<FormTokenBody> {
    let now = runtime.clock.now_epoch_millis();
    Json(FormTokenBody {
        form_token: runtime.bot_mitigation.issue_token(now),
    })
}

fn compose_router(
    public_auth: Router<AppState>,
    public_read: Router<AppState>,
    state: AppState,
) -> Router {
    // NOT consent-gated: gating status, consent or sign-out deadlocks the flow.
    let protected = Router::new()
        .route("/api/accounts/me", get(get_me).delete(delete_account))
        // NOT consent-gated: exporting your own data is an always-available
        // right, the same carve-out as delete.
        .route(
            "/api/accounts/me/export",
            get(account_export::export_account_data),
        )
        // The same carve-out as the export beside it. It belongs in this tree
        // and nowhere else: the same route under `public_read_routes()` would
        // compile, receive no `CurrentAccount`, and bypass authentication entirely.
        .route(
            "/api/accounts/me/check-ins",
            get(check_in_history::list_check_in_history),
        )
        .route("/api/accounts/me/callsign", put(set_callsign))
        .route("/api/accounts/me/profile", put(update_profile))
        // NOT consent-gated: a profile edit, not a net action.
        .merge(avatar::avatar_routes())
        .route(
            "/api/accounts/me/qrz-credentials",
            put(set_qrz_credentials).delete(clear_qrz_credentials),
        )
        .route("/api/accounts/me/email-change", post(request_email_change))
        .route("/api/sessions/current", delete(delete_current_session))
        .route("/api/consents", post(create_consent))
        // Consent and callsign are checked in-handler.
        .merge(net_definitions::net_definition_routes())
        // NOT public: it joins the protected tree, never the ungated set where
        // discovery lives.
        .merge(favorites::favorite_routes())
        // Owner-only in-handler, over the session's definition owner set.
        .merge(net_sessions::net_session_routes())
        // The upgrade GET rides the same session cookie, so it sits behind the
        // same gates as its sibling REST routes.
        .merge(crate::ws::ws_routes())
        // Session-gated so `CurrentAccount` is injected, then admin-gated
        // in-handler. NOT consent-gated: an admin must always be able to act.
        .merge(admin::admin_routes())
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_session,
        ));

    // The merge order is load-bearing. `/by-token/{token}` is a distinct,
    // longer path than the protected `/{id}`, so a well-formed token request
    // never contends with it; the two bare "no token" paths DO collide with
    // `/{id}` where id = "by-token", and matchit's static-over-dynamic
    // preference is what keeps those in the public set instead of falling into
    // `require_session`. The read governor wraps these handlers without
    // re-registering any path, so the routing is undisturbed.
    let request_timeout = state.runtime.request_timeout;
    let routes = public_auth
        .merge(public_read)
        .merge(protected)
        .merge(health::health_routes())
        .with_state(state);
    bounds::with_request_bounds(routes, request_timeout)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MagicLinkRequest {
    email: String,
    /// Bot-mitigation form token — the signed, timestamped token the
    /// client fetched from `GET /api/form-tokens`. Absent when mitigation is off.
    #[serde(default)]
    form_token: Option<String>,
    /// Honeypot field — a hidden input a real user leaves empty. Any
    /// non-empty value silently drops the request. Named `hp_field` rather than
    /// something like `website`/`url`/`email`, which some password managers and
    /// privacy/anti-fingerprinting extensions autofill into hidden inputs
    /// regardless of visibility because the name matches a known profile field.
    /// A neutral name has no such semantic target.
    #[serde(default)]
    hp_field: Option<String>,
}

#[derive(Deserialize)]
struct SessionRequest {
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsentRequest {
    terms_version: String,
}

#[derive(Deserialize)]
struct CallsignRequest {
    callsign: String,
}

#[derive(Deserialize)]
struct EmailChangeRequest {
    email: String,
}

#[derive(Deserialize)]
struct ConfirmEmailChangeRequest {
    token: String,
}

/// PUT full-replace body: each field's submitted value is
/// parsed and stored; `null`, omitted, or empty-after-trim clears it.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ProfileRequest {
    display_name: Option<String>,
    location: Option<String>,
    grid: Option<String>,
    avatar_url: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountBody {
    id: Uuid,
    email: String,
    email_verified_at: Option<String>,
    consent_required: bool,
    required_terms_version: &'static str,
    callsign: Option<String>,
    display_name: Option<String>,
    location: Option<String>,
    grid: Option<String>,
    avatar_url: Option<String>,
    /// Always derived from the stored email; the client's effective avatar
    /// is `avatarUrl ?? gravatarUrl`.
    gravatar_url: String,
    /// Whether QRZ callbook credentials are stored for this account.
    /// Write-only surface: only this boolean is ever exposed — never the stored
    /// callsign/password. Additive to the account shape; every prior field is
    /// unchanged.
    qrz_credentials_set: bool,
    /// Whether this account is a platform admin — the boot `ADMIN_ACCOUNT_EMAILS`
    /// allowlist decision, surfaced so the SPA knows whether to offer the admin
    /// surface at all. A render hint only: the `AdminAccount` gate is what
    /// actually enforces it, so a forged `true` buys nothing.
    is_admin: bool,
}

/// Builds the wire account view, including consent status.
async fn account_body(
    identity: &IdentityState,
    lookup: &LookupState,
    account: &Account,
) -> Result<AccountBody, ApiError> {
    let versions = identity.consents.consented_versions(account.id).await?;
    let consent_required =
        consent_verdict(&versions, CURRENT_TERMS_VERSION) == ConsentVerdict::ConsentRequired;
    // Reading existence is not decryption — no KEK needed for this boolean.
    let qrz_credentials_set = lookup.qrz_credentials.is_set(account.id).await?;
    Ok(AccountBody {
        id: account.id,
        email: account.email.clone(),
        email_verified_at: account.email_verified_at_millis.map(rfc3339),
        consent_required,
        required_terms_version: CURRENT_TERMS_VERSION,
        callsign: account.callsign.clone(),
        display_name: account.display_name.clone(),
        location: account.location.clone(),
        grid: account.grid.clone(),
        avatar_url: account.avatar_url.clone(),
        gravatar_url: gravatar_url(&account.email),
        qrz_credentials_set,
        is_admin: netroll_domain::admin::is_admin(&account.email, &identity.admin_allowlist),
    })
}

pub(crate) fn rfc3339(epoch_millis: u64) -> String {
    chrono::DateTime::from_timestamp_millis(epoch_millis as i64)
        .expect("stored timestamps are in chrono range")
        .to_rfc3339()
}

/// RFC 5321 forward-path limit; anything longer cannot be a real mailbox
/// and would otherwise flow unbounded into storage and the limiter map.
const MAX_EMAIL_LEN: usize = 254;

fn plausible_email(email: &str) -> bool {
    // Validated with the SAME parser the mail adapter delivers with, so an
    // accepted address can never resurface later as a mail-path failure.
    email.len() <= MAX_EMAIL_LEN && is_deliverable_address(email)
}

async fn create_magic_link(
    State(identity): State<IdentityState>,
    State(delivery): State<DeliveryState>,
    State(runtime): State<RuntimeState>,
    client: client_ip::ClientIp,
    AppJson(body): AppJson<MagicLinkRequest>,
) -> Result<StatusCode, ApiError> {
    let email = normalize_email(&body.email);
    if !plausible_email(&email) {
        return Err(ApiError::validation("email is not a deliverable address"));
    }

    let now = runtime.clock.now_epoch_millis();
    // Bot mitigation: a honeypot/timing failure yields the SAME
    // uniform 202 a legitimate request gets — issuing no token, sending no mail —
    // so a bot cannot distinguish rejection from success (and no new enumeration
    // oracle is introduced). A no-op when mitigation is disabled.
    if runtime
        .bot_mitigation
        .verify(body.form_token.as_deref(), body.hp_field.as_deref(), now)
        == BotVerdict::Bot
    {
        // Account-id-less: there is no PII to log, and the reason stays vague.
        tracing::info!("magic link request dropped by bot mitigation");
        return Ok(StatusCode::ACCEPTED);
    }

    // Checked BEFORE any token is issued or mail is sent.
    if let Err(retry_after_secs) = identity.email_limiter.check(&email) {
        return Err(ApiError::RateLimited { retry_after_secs });
    }

    // Checked AFTER the per-address quota, so a single-address abuser still
    // gets an honest 429 rather than silently spending instance budget behind
    // a 202.
    //
    // TWO-TIER: every request draws the general pool first, and only once that
    // is spent may an address that recently signed in here fall back to the
    // smaller reserve. A campaign against unknown addresses therefore cannot
    // lock returning users out of the only authentication path this app has,
    // and total mail stays bounded by general + reserve. Letting a proven
    // address SKIP the bucket left the total unbounded once an attacker spent
    // one capped cell per catch-all address to establish exemptions.
    //
    // Membership is proof of control, NOT an account lookup: this handler never
    // asks whether the address has an account and its response is uniform
    // either way. Drawing the general pool first is what makes the two branches
    // indistinguishable in the unsaturated case, where `contains` is not
    // consulted at all. A denied `check()` spends nothing, so the fallback
    // cannot be starved by the general pool's refusal.
    //
    // One client may spend only its share of the general pool, so one source
    // cannot use up first-time sign-in for everyone. The share is checked
    // first: governor cannot peek, so whichever of the two goes first spends a
    // cell even when the second refuses, and a refused share must not have
    // spent an instance-wide one. A request the share refuses still reaches the
    // reserve on the reserve's own terms, and its answer is the same 202.
    let within_share = identity
        .magic_link_client_share_limiter
        .check(&client.share_key())
        .is_ok();
    if !within_share {
        // Static reason only: no address, no client key.
        tracing::warn!("magic link per-client share spent");
    }
    let admitted = (within_share && identity.magic_link_aggregate_limiter.check().is_ok())
        || (identity.known_addresses.contains(&email, now)
            && identity.magic_link_reserve_limiter.check().is_ok());
    if !admitted {
        // Drops onto the same silent 202 the bot verdict uses: no token, no
        // mail, and nothing in the response to tell an attacker the cap fired
        // (a `Retry-After` here would itself be the announcement). Static
        // reason only — no address, no count. A share refusal has its own
        // line above and never drew on the cap, so it does not also claim the
        // cap was reached.
        if within_share {
            tracing::warn!("magic link aggregate send cap reached");
        }
        return Ok(StatusCode::ACCEPTED);
    }

    let token = tokens::generate();
    identity
        .magic_links
        .issue(&email, token.hash, now + MAGIC_LINK_TTL_MILLIS)
        .await?;
    let link = format!(
        "{}/auth/verify?token={}",
        runtime.public_base_url, token.wire
    );
    if delivery
        .mailer
        .send_magic_link(&email, &link)
        .await
        .is_err()
    {
        // Delivery failure keeps the uniform 202: a 5xx here would let a
        // relay's RCPT-time rejections probe which addresses exist. Static
        // message only — SMTP error text can echo the recipient.
        tracing::error!("magic link mail delivery failed");
    }
    // No email, no token in the event.
    tracing::info!("magic link issued");

    // Identical response whether or not the email has an account — no
    // enumeration oracle.
    Ok(StatusCode::ACCEPTED)
}

async fn create_session(
    State(identity): State<IdentityState>,
    State(nets): State<NetsState>,
    State(lookup): State<LookupState>,
    State(runtime): State<RuntimeState>,
    AppJson(body): AppJson<SessionRequest>,
) -> Result<Response, ApiError> {
    let Some(hash) = tokens::decode_to_hash(&body.token) else {
        return Err(ApiError::MagicLinkInvalid);
    };
    let now = runtime.clock.now_epoch_millis();

    let found = identity.magic_links.find(hash).await?;
    match magic_link_verdict(found.as_ref(), now) {
        MagicLinkVerdict::Valid => {}
        MagicLinkVerdict::Expired => return Err(ApiError::MagicLinkExpired),
        MagicLinkVerdict::Consumed => return Err(ApiError::MagicLinkConsumed),
        MagicLinkVerdict::Invalid => return Err(ApiError::MagicLinkInvalid),
    }

    // One atomic UPDATE enforces single-use, judged against the same `now`
    // as the verdict above — the database clock never decides expiry.
    let Some(email) = identity.magic_links.consume(hash, now).await? else {
        // A miss after a Valid verdict means another request won the race;
        // re-judge from storage so the refusal states the truthful reason.
        let lost = identity.magic_links.find(hash).await?;
        return Err(match magic_link_verdict(lost.as_ref(), now) {
            MagicLinkVerdict::Expired => ApiError::MagicLinkExpired,
            MagicLinkVerdict::Invalid => ApiError::MagicLinkInvalid,
            MagicLinkVerdict::Consumed | MagicLinkVerdict::Valid => ApiError::MagicLinkConsumed,
        });
    };

    // The consumed link is the proof of email control: the domain
    // decision is gated on that proof, never an email-string match.
    let proof = EmailControlProof { email };
    let existing = identity.accounts.find_by_email(&proof.email).await?;
    // Finalize-on-access: a soft-deleted account whose
    // grace window has elapsed but that the background sweep hasn't reached
    // is hard-deleted here and treated as absent, so `on_magic_link_consumed`
    // mints a FRESH account rather than resurrecting the past-window one —
    // making correctness independent of the finalizer's timing and freeing
    // the email. `Active` and `InGraceWindow` flow through VerifyAndAttach
    // unchanged, whose UPDATE now clears `deleted_at` (the undelete).
    let existing = match existing {
        Some(account)
            if deletion_verdict(account.deleted_at_millis, now, DELETION_GRACE_MILLIS)
                == DeletionVerdict::Finalizable =>
        {
            // `finalize_account` refuses to remove a `disabled_at`-set account,
            // because disabling must not hard-delete data even once an
            // independently pending self-deletion's grace window elapses. When
            // it reports no row removed, treat the account as the ordinary
            // EXISTING account below, never as freshly absent, so the
            // `disabled_at` check further down refuses it distinctly instead of
            // this login resurrecting it under the "create a fresh account" branch.
            // Once the row is gone, every file named for its id goes with it,
            // whatever the row last named — blob storage has no cascade (see
            // `avatar_cleanup`).
            let finalized = identity.accounts.finalize_account(account.id).await?;
            if finalized {
                crate::avatar_cleanup::delete_owned_avatars(
                    runtime.avatar_store.as_ref(),
                    account.id,
                )
                .await;
            }
            if !finalized {
                Some(account)
            } else {
                // Finalizing here may have emptied a solely-owned net's owner set
                // (the account cascade) — archive it immediately rather than
                // waiting up to a finalizer tick. Cheap idempotent
                // UPDATE; the ≤60 s sweep is the backstop either way — so a
                // transient failure here is swallowed-and-logged, matching the
                // finalizer's own posture (finalizer.rs), rather than propagated:
                // the account is ALREADY finalized (irreversible) and the
                // single-use magic-link token is already consumed by this point,
                // so failing the whole login over best-effort archival housekeeping
                // would strand the user with a burned token and no session for no
                // corrective benefit — the next tick reconciles regardless.
                if let Err(_err) = nets.net_definitions.archive_ownerless(now).await {
                    tracing::error!(
                        "ownerless-net archive-on-access sweep failed; the periodic finalizer tick will reconcile"
                    );
                }
                None
            }
        }
        other => other,
    };

    // A disabled account is refused BEFORE `VerifyAndAttach`'s
    // mutating UPDATE runs, not just after: that UPDATE
    // unconditionally clears `deleted_at` (the undelete) as a side effect,
    // so checking only afterward would let an ultimately-refused sign-in attempt
    // silently cancel a disabled account's own independent self-deletion grace
    // window. The magic-link token is already single-use-consumed either way
    // (no oracle gained by checking early), so refusing here changes nothing
    // observable except removing this unwanted mutation.
    if existing
        .as_ref()
        .is_some_and(|account| account.disabled_at_millis.is_some())
    {
        return Err(ApiError::AccountDisabled);
    }
    let account = match on_magic_link_consumed(&proof, existing.as_ref()) {
        ConsumptionOutcome::CreateAccountVerifyAndAttach { email } => {
            identity
                .accounts
                .create_verified_and_attach(&email, now)
                .await?
        }
        ConsumptionOutcome::VerifyAndAttach { account_id } => {
            identity.accounts.verify_and_attach(account_id, now).await?;
            identity
                .accounts
                .find_by_id(account_id)
                .await?
                .ok_or(StorageError::from(StorageFault::NotFound))?
        }
    };

    // A disabled account is distinctly refused at the
    // VERIFY/redemption step — NOT at the magic-link REQUEST step (which stays a
    // uniform 202, no enumeration oracle). Refused BEFORE any session row is
    // minted, so a disabled abuser cannot sign into a broken state; only an
    // admin `reenable` clears `disabled_at` (a self-sign-in never does).
    if account.disabled_at_millis.is_some() {
        return Err(ApiError::AccountDisabled);
    }

    // The ONLY writer of the proven-control set. Consuming the
    // single-use link above is what proves the requester controls the address —
    // seeding this from `create_magic_link` would hand an attacker the cap
    // exemption — but it sits BELOW both `AccountDisabled` refusals, not
    // immediately after `consume`: an operator who disables an
    // abuser must not keep having that abuser's every refused redemption refresh
    // its 30-day reserve access. Membership therefore means control was proven
    // and no refusal above fired; the steps BELOW can still fail the request
    // (`account_body` or the session insert returning 500) with the address
    // already remembered, so it is not quite "a session was minted". No security
    // consequence — control was proven and neither disabled check tripped. A pure
    // in-memory side effect: it cannot fail, and it changes no status, no error
    // path, and no verdict handling above or below.
    identity.known_addresses.remember(&proof.email, now);

    // Built before the session is inserted: if this lookup fails, the
    // request must fail with no session row ever created — never an
    // orphaned session the client has no cookie to prove.
    let body = account_body(&identity, &lookup, &account).await?;

    let session = tokens::generate();
    // No target id (the session is the actor's own) and no email or token in
    // the row. Written in the session insert's transaction: a failed append
    // mints no session, and the consumed link cannot be redeemed again.
    let audit = audit_entry(
        account.id,
        AuditAction::SignedIn.as_str(),
        AuditSubject::target("session", None),
        None,
    );
    identity
        .sessions
        .insert_audited(
            account.id,
            session.hash,
            now,
            now + SESSION_ABSOLUTE_MILLIS,
            Some(audit),
        )
        .await?;
    tracing::info!(account_id = %account.id, "session established");

    let mut response = (StatusCode::CREATED, Json(body)).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        session_cookie(&session.wire)
            .parse()
            .expect("cookie value is base64url"),
    );
    Ok(response)
}

async fn get_me(
    State(identity): State<IdentityState>,
    State(lookup): State<LookupState>,
    Extension(current): Extension<CurrentAccount>,
) -> Result<Json<AccountBody>, ApiError> {
    let account = identity
        .accounts
        .find_by_id(current.account_id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    Ok(Json(account_body(&identity, &lookup, &account).await?))
}

/// `DELETE /api/accounts/me` — soft-deletes the signed-in account into the
/// grace/undelete window and revokes every session in one transaction.
///
/// Deliberately NOT consent-gated: deletion is a data right a user must be able
/// to exercise even while refusing the terms, and a consent-gated delete would
/// trap an unconsented user. Returns 204 and a cleared cookie.
///
/// Idempotent: both `Deleted` and `AlreadyPending` are a successful 204. A
/// sequential repeat is unreachable, since the first delete revokes this
/// session, but a truly concurrent race can still land `AlreadyPending` when
/// both auth checks pass before either revoke commits. Only `Deleted` appends
/// the audit row, so a racing repeat never mints a second one.
async fn delete_account(
    State(identity): State<IdentityState>,
    State(runtime): State<RuntimeState>,
    Extension(current): Extension<CurrentAccount>,
) -> Result<Response, ApiError> {
    let now = runtime.clock.now_epoch_millis();
    // The repo writes the row ONLY on `Deleted`: a concurrent racing repeat
    // landing `AlreadyPending` recorded the SAME decision a moment earlier and
    // must not mint a second row for it. The later timer-driven hard delete is
    // a mechanical consequence of this decision and has no acting account, so
    // it is not separately audited.
    let audit = audit_entry(
        current.account_id,
        AuditAction::AccountSelfDeleted.as_str(),
        AuditSubject::target("account", Some(current.account_id)),
        None,
    );
    match identity
        .accounts
        .soft_delete_audited(current.account_id, now, Some(audit))
        .await
    {
        Ok(_outcome) => {}
        // The account vanished mid-request — the `get_me`/`set_callsign`
        // "account no longer exists ⇒ 401" convention.
        Err(err) if err.is_not_found() => return Err(ApiError::Unauthenticated),
        Err(err) => return Err(err.into()),
    };
    // Account id ONLY — never the email.
    tracing::info!(account_id = %current.account_id, "account deletion requested");

    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        clear_session_cookie()
            .parse()
            .expect("static cookie string"),
    );
    Ok(response)
}

async fn set_callsign(
    State(identity): State<IdentityState>,
    State(lookup): State<LookupState>,
    State(runtime): State<RuntimeState>,
    ConsentedAccount(current): ConsentedAccount,
    AppJson(body): AppJson<CallsignRequest>,
) -> Result<Json<AccountBody>, ApiError> {
    let account = identity
        .accounts
        .find_by_id(current.account_id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;

    // Defensive: every account is verified by construction today, but a future
    // auth method may not be, so refuse the claim rather than assume it.
    if account.email_verified_at_millis.is_none() {
        return Err(ApiError::EmailUnverified);
    }

    let parsed =
        parse_callsign(&body.callsign).map_err(|e| ApiError::CallsignInvalid(e.to_string()))?;

    let now = runtime.clock.now_epoch_millis();
    match identity
        .accounts
        .set_callsign(account.id, parsed.as_str(), now)
        .await?
    {
        SetCallsignOutcome::Taken => return Err(ApiError::CallsignTaken),
        SetCallsignOutcome::Reserved => {}
    }
    tracing::info!(account_id = %account.id, callsign = %parsed, "callsign set");

    // A callsign is public radio data, so it is safe in a log line; the email
    // is the sensitive field, never this one.
    let updated = identity
        .accounts
        .find_by_id(account.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    Ok(Json(account_body(&identity, &lookup, &updated).await?))
}

/// Whole-request validation copy for a free-text field guarded by
/// [`netroll_domain::profile`]'s bounded-text parsers.
///
/// Shared by the profile PUT and by every roster-entry field guarded by those
/// parsers — name, location, note and signal report — because both surfaces
/// render the `detail` in a SECTION-level alert covering several fields at once
/// (`DisplayLocationSection.tsx`, `LiveSessionPage.tsx:491`) — so the sentence has
/// to name the field itself; the reader has no highlighted input to look at.
///
/// Every caller MUST go through this (or another composer). `ProfileError`'s own
/// `Display` is a subjectless fragment: rendering it straight into `detail`
/// names no field and is neither register `problem.rs` codifies.
///
/// It exists because the typed [`ProfileError`] used to be discarded here
/// (`.map_err(|_| …)`, `fn name_error(_e: …)`) and both faults answered by
/// reciting BOTH rules. The domain knows which rule was broken; this says it.
pub(crate) fn profile_field_message(field: &str, error: ProfileError) -> String {
    match error {
        ProfileError::TooLong { max_chars } => {
            format!("The {field} is longer than {max_chars} characters — shorten it and try again.")
        }
        ProfileError::IllegalCharacter(offender) => format!(
            "The {field} contains {} — remove it and try again.",
            describe_illegal_character(offender)
        ),
        ProfileError::NotHttps => {
            format!("The {field} needs to start with https:// — correct it and try again.")
        }
        ProfileError::WhitespaceInUrl => {
            format!("The {field} contains a space — remove it and try again.")
        }
        ProfileError::AvatarNotOwned => format!(
            "The {field} points at an uploaded image that is not yours — upload your own or clear it."
        ),
    }
}

/// Normalizes one submitted profile field: `None` or empty-after-trim
/// means "clear"; anything else must pass `parse` (fail fast on the first
/// error — PUT-replace semantics).
fn parse_profile_field<E>(
    submitted: Option<&str>,
    parse: impl Fn(&str) -> Result<String, E>,
) -> Result<Option<String>, E> {
    match submitted {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => parse(s).map(Some),
    }
}

/// `PUT /api/accounts/me/profile` — full-replace of the four profile
/// fields.
///
/// Consent-gated but, unlike `set_callsign`, deliberately NOT
/// email-verified-gated: the verified gate covers callsign, net creation and
/// self-check-in only, and profile fields are not squattable identity.
///
/// Gravatar privacy note, accepted and documented: `gravatarUrl` embeds a
/// SHA-256 of the account email, so rendering it sends that hash to
/// gravatar.com. Only the user's own profile page renders it today; putting
/// other people's avatars on a public page must re-confront the leak.
async fn update_profile(
    State(identity): State<IdentityState>,
    State(lookup): State<LookupState>,
    State(runtime): State<RuntimeState>,
    ConsentedAccount(current): ConsentedAccount,
    AppJson(body): AppJson<ProfileRequest>,
) -> Result<Json<AccountBody>, ApiError> {
    let account = identity
        .accounts
        .find_by_id(current.account_id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;

    let display_name = parse_profile_field(body.display_name.as_deref(), parse_display_name)
        .map_err(|e| ApiError::validation(profile_field_message("display name", e)))?;
    let location = parse_profile_field(body.location.as_deref(), parse_location)
        .map_err(|e| ApiError::validation(profile_field_message("location", e)))?;
    let grid = parse_profile_field(body.grid.as_deref(), |s| {
        parse_grid(s).map(|g| g.into_inner())
    })
    .map_err(|e| ApiError::GridInvalid(e.to_string()))?;
    let avatar_url = parse_profile_field(body.avatar_url.as_deref(), parse_avatar_url)
        .map_err(|e| ApiError::validation(profile_field_message("avatar URL", e)))?;
    // Judged on the parsed (trimmed) value, the one that would be stored. A
    // stored path names a file, and removal and a replacing upload delete
    // what the row names, so accepting another account's path would hand this
    // account a way to delete that account's photo.
    if let Some(path) = avatar_url.as_deref()
        && is_stored_avatar_path(path)
        && !is_owned_avatar_path(path, account.id)
    {
        return Err(ApiError::validation(profile_field_message(
            "avatar URL",
            ProfileError::AvatarNotOwned,
        )));
    }

    let fields = ProfileFields {
        display_name,
        location,
        grid,
        avatar_url,
    };
    let now = runtime.clock.now_epoch_millis();
    identity
        .accounts
        .update_profile(account.id, &fields, now)
        .await?;
    // Account id ONLY: location and grid are home-location PII, the opposite of
    // callsign's public radio data, and a display name adds nothing here.
    tracing::info!(account_id = %account.id, "profile updated");

    let updated = identity
        .accounts
        .find_by_id(account.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    Ok(Json(account_body(&identity, &lookup, &updated).await?))
}

#[derive(Deserialize)]
struct QrzCredentialsRequest {
    callsign: String,
    password: String,
}

/// `PUT /api/accounts/me/qrz-credentials` — seals and stores the signed-in
/// account's QRZ callbook credentials.
///
/// Write-only: the response carries no credential value, and no endpoint ever
/// returns the stored password (`GET /me` exposes only `qrzCredentialsSet`).
/// The domain validates BEFORE any crypto runs (422 on invalid); the
/// cipher then seals under a fresh per-record DEK wrapped by the instance KEK,
/// and the repo persists opaque bytes. With no KEK the seal fails closed and the
/// request is a 503 `/errors/crypto-unavailable`. The request body is
/// NEVER logged.
///
/// Consent-gated via `ConsentedAccount` — a credential write is a gated action,
/// the `set_callsign`/`update_profile` posture.
async fn set_qrz_credentials(
    State(lookup): State<LookupState>,
    ConsentedAccount(current): ConsentedAccount,
    AppJson(body): AppJson<QrzCredentialsRequest>,
) -> Result<StatusCode, ApiError> {
    // Validate first — nothing is sealed or stored on a rejected input.
    // The enum serves both fields and cannot name itself; the "<field>: " prefix
    // is composed here exactly as the composed domain enums compose theirs.
    let username = parse_qrz_username(&body.callsign)
        .map_err(|e| ApiError::QrzCredentialsInvalid(format!("QRZ callsign: {e}")))?;
    let password = parse_qrz_password(&body.password)
        .map_err(|e| ApiError::QrzCredentialsInvalid(format!("QRZ password: {e}")))?;
    let creds = QrzCredentials { username, password };

    let sealed = lookup
        .credential_cipher
        .seal(current.account_id, &creds)
        .map_err(|e| match e {
            // No KEK on this instance ⇒ fail closed, surfaced as 503.
            CipherError::KekUnavailable => ApiError::CryptoUnavailable,
            // A seal that fails for any other reason is an internal fault; its
            // detail is deliberately dropped (never a crypto oracle).
            CipherError::SealFailed | CipherError::OpenFailed => {
                ApiError::Internal("sealing QRZ credentials failed")
            }
        })?;
    lookup
        .qrz_credentials
        .set(current.account_id, &sealed)
        .await?;
    // Account id ONLY — never the credential values; no request-body log.
    tracing::info!(account_id = %current.account_id, "qrz credentials set");
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/accounts/me/qrz-credentials` — clears the stored QRZ
/// credentials. Idempotent: clearing a credential-less
/// account is a 204 no-op. Needs no KEK (deleting ciphertext is not decryption).
async fn clear_qrz_credentials(
    State(lookup): State<LookupState>,
    ConsentedAccount(current): ConsentedAccount,
) -> Result<StatusCode, ApiError> {
    lookup.qrz_credentials.delete(current.account_id).await?;
    tracing::info!(account_id = %current.account_id, "qrz credentials cleared");
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/accounts/me/email-change` — requests a change of the
/// identifying email to a new address, mailing a single-use confirmation
/// link there. The old email stays in effect until the
/// link is confirmed; nothing on `accounts` changes here.
///
/// Consent-gated via `ConsentedAccount` — an identity change is a gated
/// action (the profile-write posture).
async fn request_email_change(
    State(identity): State<IdentityState>,
    State(delivery): State<DeliveryState>,
    State(runtime): State<RuntimeState>,
    ConsentedAccount(current): ConsentedAccount,
    AppJson(body): AppJson<EmailChangeRequest>,
) -> Result<StatusCode, ApiError> {
    let account = identity
        .accounts
        .find_by_id(current.account_id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;

    let new_email = normalize_email(&body.email);
    if !plausible_email(&new_email) {
        return Err(ApiError::validation("email is not a deliverable address"));
    }
    // Same-address is a no-op the user should not be asked to confirm; both
    // sides are already normalized (accounts store normalized email).
    if new_email == account.email {
        return Err(ApiError::validation(
            "that is already the email on this account",
        ));
    }

    // The caller's OWN quota comes first: keyed on the
    // account, so it reveals nothing about `new_email` and can be an honest
    // 429, and placed before the two SHARED checks below so a throttled account
    // spends no per-address or instance-wide cell. Without it one consented
    // account could drain the instance budget by rotating targets.
    if let Err(retry_after_secs) = identity.email_change_limiter.check(&account.id.to_string()) {
        return Err(ApiError::RateLimited { retry_after_secs });
    }

    // Checked BEFORE the taken-probe or any mail: the shared per-address
    // limiter caps the authenticated enumeration oracle too (rationale).
    if let Err(retry_after_secs) = identity.email_limiter.check(&new_email) {
        return Err(ApiError::RateLimited { retry_after_secs });
    }

    // The instance-wide send cap, whose buckets this path shares. Checked
    // BEFORE the taken-probe so the decision cannot correlate with
    // `new_email`'s account status, and it must land here rather than after,
    // for the same reason the per-address check above does.
    //
    // Unlike `create_magic_link`, reserve access here is NOT gated on
    // `known_addresses.contains`. Gating on the TARGET's membership would make
    // admit-vs-capped correlate with whether `new_email` has signed in here, an
    // account-status leak, and `new_email` is not an address THIS caller has
    // proven control of, so membership would prove nothing about them. The
    // caller's live, unrevoked session is that proof, checked live rather than
    // through a 30-day set.
    //
    // The account's share of the general pool sits in the same position as the
    // client share on `create_magic_link`, and for the same reason goes before
    // the general draw. It is its own instance, keyed on the account, so it
    // never meets a client-address key.
    let within_share = identity
        .magic_link_account_share_limiter
        .check(&account.id.to_string())
        .is_ok();
    if !within_share {
        // Static reason only: no address, no account key.
        tracing::warn!("email change per-account share spent");
    }
    let admitted = (within_share && identity.magic_link_aggregate_limiter.check().is_ok())
        || identity.magic_link_reserve_limiter.check().is_ok();
    if !admitted {
        // Same silent-success shape `create_magic_link` uses: no token, no mail,
        // and the taken-probe below never runs, so a capped response cannot
        // leak `new_email`'s account status. Static reason only — no
        // address, no count. As there, a share refusal has its own line and
        // never drew on the cap.
        if within_share {
            tracing::warn!("email change aggregate send cap reached");
        }
        return Ok(StatusCode::ACCEPTED);
    }

    // Courteous request-time fast-fail; the `accounts.email` unique
    // constraint is the invariant, re-checked atomically at confirm.
    if identity.accounts.find_by_email(&new_email).await?.is_some() {
        return Err(ApiError::EmailTaken);
    }

    let now = runtime.clock.now_epoch_millis();
    let token = tokens::generate();
    identity
        .email_changes
        .issue(
            account.id,
            &new_email,
            token.hash,
            now + MAGIC_LINK_TTL_MILLIS,
        )
        .await?;
    let link = format!(
        "{}/auth/confirm-email-change?token={}",
        runtime.public_base_url, token.wire
    );
    if delivery
        .mailer
        .send_email_change(&new_email, &link)
        .await
        .is_err()
    {
        // Mail failure keeps the 202 (the sign-in posture): SMTP error text can
        // echo the recipient; the user's recovery is re-requesting.
        tracing::error!("email change mail delivery failed");
    }
    // Account id only — either address is PII in logs.
    tracing::info!(account_id = %account.id, "email change requested");

    Ok(StatusCode::ACCEPTED)
}

/// `POST /api/email-changes` — consumes a confirmation link, swapping the
/// identifying email, re-verifying it, and revoking every session for the
/// account in one transaction.
///
/// Public + token-scoped: the link opens from the NEW mailbox, possibly on a
/// device with no session — the token is the credential (as sign-in treats
/// its link). No cookie is set or cleared: the presented cookie (if any)
/// points at a now-revoked session, and the middleware's verdict handles it.
async fn confirm_email_change(
    State(identity): State<IdentityState>,
    State(delivery): State<DeliveryState>,
    State(runtime): State<RuntimeState>,
    AppJson(body): AppJson<ConfirmEmailChangeRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let Some(hash) = tokens::decode_to_hash(&body.token) else {
        return Err(ApiError::EmailChangeInvalid);
    };
    let now = runtime.clock.now_epoch_millis();

    let found = identity.email_changes.find(hash).await?;
    match email_change_verdict(found.as_ref(), now) {
        MagicLinkVerdict::Valid => {}
        MagicLinkVerdict::Expired => return Err(ApiError::EmailChangeExpired),
        MagicLinkVerdict::Consumed => return Err(ApiError::EmailChangeConsumed),
        MagicLinkVerdict::Invalid => return Err(ApiError::EmailChangeInvalid),
    }

    match identity.email_changes.confirm(hash, now).await? {
        ConfirmEmailChangeOutcome::Changed {
            account_id,
            old_email,
            new_email,
        } => {
            // Fire-and-forget courtesy notice to the old address; delivery
            // failure logs a static line and never fails the request. The
            // old address comes from `confirm`'s own transaction (read
            // alongside the swap), never a separate pre-confirm query — a
            // sibling pending token for this account could otherwise be
            // confirmed in the gap and make a pre-fetched address stale.
            if delivery
                .mailer
                .send_email_change_notice(&old_email, &new_email)
                .await
                .is_err()
            {
                tracing::error!("email change notice delivery failed");
            }
            // Account id ONLY — neither address in the audit line.
            tracing::info!(account_id = %account_id, "identifying email changed");
            Ok(Json(serde_json::json!({ "email": new_email })))
        }
        ConfirmEmailChangeOutcome::EmailTaken => Err(ApiError::EmailTaken),
        ConfirmEmailChangeOutcome::NotConsumable => {
            // A miss after a Valid verdict means another request won the
            // race; re-judge from storage for the truthful refusal.
            let lost = identity.email_changes.find(hash).await?;
            Err(match email_change_verdict(lost.as_ref(), now) {
                MagicLinkVerdict::Expired => ApiError::EmailChangeExpired,
                MagicLinkVerdict::Invalid => ApiError::EmailChangeInvalid,
                MagicLinkVerdict::Consumed | MagicLinkVerdict::Valid => {
                    ApiError::EmailChangeConsumed
                }
            })
        }
    }
}

async fn create_consent(
    State(identity): State<IdentityState>,
    State(runtime): State<RuntimeState>,
    Extension(current): Extension<CurrentAccount>,
    AppJson(body): AppJson<ConsentRequest>,
) -> Result<StatusCode, ApiError> {
    let now = runtime.clock.now_epoch_millis();
    // Only the version the server currently asks for may be recorded; a
    // stale gate page must not consent the user to superseded terms.
    let record = record_consent(&body.terms_version, CURRENT_TERMS_VERSION, now)
        .map_err(|_| ApiError::ConsentVersionMismatch)?;
    let inserted = identity
        .consents
        .record(current.account_id, &record)
        .await?;
    if inserted {
        // Account id + version only — no email/PII in fields. Only
        // the real acceptance is logged; a duplicate POST that hit the
        // idempotent no-op path must not multiply the audit trail.
        tracing::info!(
            account_id = %current.account_id,
            terms_version = %record.terms_version,
            "consent recorded"
        );
    }
    Ok(StatusCode::CREATED)
}

async fn delete_current_session(
    State(identity): State<IdentityState>,
    State(runtime): State<RuntimeState>,
    Extension(current): Extension<CurrentAccount>,
) -> Result<Response, ApiError> {
    // The audit row needs the injected clock: `sessions.revoke` uses the DB
    // clock, which must never decide an audit `occurred_at`.
    let now = runtime.clock.now_epoch_millis();
    // No target id, no PII. The repo writes the row ONLY when this request
    // revoked the session, in the revoke's transaction: a concurrent repeat
    // must not mint a second row, and a failed append leaves the session live.
    let audit = audit_entry(
        current.account_id,
        AuditAction::SignedOut.as_str(),
        AuditSubject::target("session", None),
        None,
    );
    identity
        .sessions
        .revoke_audited(current.token_hash, now, Some(audit))
        .await?;
    tracing::info!(account_id = %current.account_id, "session revoked");

    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        clear_session_cookie()
            .parse()
            .expect("static cookie string"),
    );
    Ok(response)
}

fn session_cookie(wire_token: &str) -> String {
    // Max-Age mirrors the 30-day absolute cap; the Postgres row remains the
    // authority (idle expiry and revocation are server-side).
    format!(
        "{SESSION_COOKIE}={wire_token}; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age={}",
        SESSION_ABSOLUTE_MILLIS / 1000
    )
}

fn clear_session_cookie() -> String {
    format!("{SESSION_COOKIE}=; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=0")
}
