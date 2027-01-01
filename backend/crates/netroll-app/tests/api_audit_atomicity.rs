// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! An audited action and its audit row commit together or not at all: with
//! the row refused, every audited write leaves no trace and every audited
//! admin read serves nothing.

mod support;

use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use netroll_domain::admin::AdminCapability;
use netroll_domain::audit::AuditAction;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::accounts::{account_id, open_session, record_consent, reserve_callsign};
use support::app::{TestApp, test_app_configured};
use uuid::Uuid;

const ADMIN_EMAIL: &str = "admin@example.com";

// --- Harness ---------------------------------------------------------------

async fn test_app() -> TestApp {
    test_app_configured(|state| state.with_admin_allowlist(vec![ADMIN_EMAIL.to_owned()])).await
}

/// Bounded, so a wrong implementation that deadlocks fails instead of hanging
/// the suite.
async fn send_json(
    router: Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    cookie: Option<&str>,
) -> (StatusCode, Value) {
    bounded(support::http::send_json(router, method, uri, body, cookie)).await
}

async fn bounded<T>(answer: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), answer)
        .await
        .expect("answered within 10 s")
}

/// A fresh magic-link token for `email`, not yet redeemed.
async fn sign_in_token(app: &TestApp, email: &str) -> String {
    let request = json!({ "email": email });
    bounded(support::accounts::sign_in_token(app, request)).await
}

/// Signs in, records consent, reserves a callsign: the full owner gate.
async fn sign_in(app: &TestApp, email: &str, callsign: &str) -> String {
    let token = sign_in_token(app, email).await;
    let (cookie, _) = bounded(open_session(app, &token)).await;
    bounded(record_consent(app, &cookie)).await;
    bounded(reserve_callsign(app, &cookie, callsign)).await;
    cookie
}

async fn new_definition(app: &TestApp, owner: &str, title: &str) -> Uuid {
    let (status, body) = send_json(
        app.router(),
        "POST",
        "/api/net-definitions",
        Some(net_body(title)),
        Some(owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "arranged: a net");
    Uuid::parse_str(body["id"].as_str().expect("id")).expect("uuid")
}

async fn start(app: &TestApp, owner: &str, definition: Uuid) -> Uuid {
    let (status, body) = send_json(
        app.router(),
        "POST",
        "/api/net-sessions",
        Some(json!({ "definitionId": definition })),
        Some(owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "arranged: a live session");
    Uuid::parse_str(body["id"].as_str().expect("session id")).expect("uuid")
}

fn net_body(title: &str) -> Value {
    json!({
        "title": title,
        "connections": [
            { "kind": "hf", "plannedFrequencyHz": 14_230_000, "band": "20m", "mode": "ssb" }
        ],
        "netCategory": "traffic",
        "netType": "open"
    })
}

async fn audit_rows(pool: &PgPool, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = $1")
        .bind(action)
        .fetch_one(pool)
        .await
        .expect("count audit rows")
}

/// Refuses every audit row from here on, in this test's own database only.
async fn refuse_audit_rows(pool: &PgPool) {
    sqlx::query(
        "CREATE FUNCTION zz_refuse_audit_row() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'audit row refused'; END $$",
    )
    .execute(pool)
    .await
    .expect("create the refusing function");
    sqlx::query(
        "CREATE TRIGGER zz_refuse_audit_row BEFORE INSERT ON audit_log
         FOR EACH ROW EXECUTE FUNCTION zz_refuse_audit_row()",
    )
    .execute(pool)
    .await
    .expect("install the refusing trigger");
}

/// records which transaction touched each audited table, in
/// this test's own database only.
async fn note_transactions(pool: &PgPool) {
    for statement in [
        "CREATE TABLE zz_tx (tbl text NOT NULL, tx bigint NOT NULL)",
        "CREATE FUNCTION zz_note_tx() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN INSERT INTO zz_tx VALUES (TG_TABLE_NAME, txid_current()); RETURN NULL; END $$",
        "CREATE TRIGGER zz_note_tx AFTER INSERT ON audit_log
         FOR EACH STATEMENT EXECUTE FUNCTION zz_note_tx()",
        "CREATE TRIGGER zz_note_tx AFTER INSERT OR UPDATE OR DELETE ON net_definitions
         FOR EACH STATEMENT EXECUTE FUNCTION zz_note_tx()",
        "CREATE TRIGGER zz_note_tx AFTER INSERT OR UPDATE OR DELETE ON sessions
         FOR EACH STATEMENT EXECUTE FUNCTION zz_note_tx()",
        "CREATE TRIGGER zz_note_tx AFTER INSERT OR UPDATE OR DELETE ON accounts
         FOR EACH STATEMENT EXECUTE FUNCTION zz_note_tx()",
        "CREATE TRIGGER zz_note_tx AFTER INSERT OR UPDATE OR DELETE ON net_sessions
         FOR EACH STATEMENT EXECUTE FUNCTION zz_note_tx()",
        "CREATE TRIGGER zz_note_tx AFTER INSERT OR UPDATE OR DELETE ON net_session_roles
         FOR EACH STATEMENT EXECUTE FUNCTION zz_note_tx()",
        "CREATE TRIGGER zz_note_tx AFTER INSERT OR UPDATE OR DELETE ON abuse_reports
         FOR EACH STATEMENT EXECUTE FUNCTION zz_note_tx()",
    ] {
        sqlx::query(statement)
            .execute(pool)
            .await
            .expect("install the transaction notes");
    }
}

/// The table an effect is written to; a view writes to none.
fn effect_table(effect: &Effect) -> Option<&'static str> {
    match effect {
        Effect::NetTitled(_)
        | Effect::DefinitionTitled(..)
        | Effect::DefinitionVersionAbove(..)
        | Effect::DefinitionArchived(_) => Some("net_definitions"),
        Effect::SessionMintedFor(_) | Effect::SessionRevokedFor(_) => Some("sessions"),
        Effect::AccountDeleted(_) | Effect::AccountDisabled(_) | Effect::AccountEnabled(_) => {
            Some("accounts")
        }
        Effect::SessionStartedFor(_) | Effect::SessionClosed(_) => Some("net_sessions"),
        Effect::RoleHeld(..) | Effect::RoleGone(..) => Some("net_session_roles"),
        Effect::ReportResolved(_) => Some("abuse_reports"),
        Effect::ViewServed => None,
    }
}

/// Whether the audit row was inserted by a transaction that also wrote `table`.
async fn row_shares_a_transaction_with(pool: &PgPool, table: &str) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM zz_tx a JOIN zz_tx e ON e.tx = a.tx
                       WHERE a.tbl = 'audit_log' AND e.tbl = $1)",
    )
    .bind(table)
    .fetch_one(pool)
    .await
    .expect("read the transaction notes")
}

// --- The audited endpoints -------------------------------------------------

/// Every handler that writes an audit row.
#[derive(Debug, Clone, Copy)]
enum Site {
    CreateNetDefinition,
    UpdateNetDefinition,
    SetConnections,
    DeleteNetDefinition,
    CreateSession,
    DeleteAccount,
    DeleteCurrentSession,
    StartSession,
    CloseSession,
    GrantRole,
    RevokeRole,
    ResolveAbuseReport,
    DisableAccount,
    ReenableAccount,
    ListAbuseReports,
    SearchObjects,
    ListAuditLog,
}

const EVERY_SITE: [Site; 17] = [
    Site::CreateNetDefinition,
    Site::UpdateNetDefinition,
    Site::SetConnections,
    Site::DeleteNetDefinition,
    Site::CreateSession,
    Site::DeleteAccount,
    Site::DeleteCurrentSession,
    Site::StartSession,
    Site::CloseSession,
    Site::GrantRole,
    Site::RevokeRole,
    Site::ResolveAbuseReport,
    Site::DisableAccount,
    Site::ReenableAccount,
    Site::ListAbuseReports,
    Site::SearchObjects,
    Site::ListAuditLog,
];

/// How a test tells whether a site's action took effect.
#[derive(Debug)]
enum Effect {
    NetTitled(&'static str),
    DefinitionTitled(Uuid, &'static str),
    DefinitionVersionAbove(Uuid, i32),
    DefinitionArchived(Uuid),
    SessionMintedFor(&'static str),
    AccountDeleted(Uuid),
    SessionRevokedFor(Uuid),
    SessionStartedFor(Uuid),
    SessionClosed(Uuid),
    RoleHeld(Uuid, Uuid),
    RoleGone(Uuid, Uuid),
    ReportResolved(Uuid),
    AccountDisabled(Uuid),
    AccountEnabled(Uuid),
    ViewServed,
}

/// One arranged request and the effect it should have.
struct Arranged {
    method: &'static str,
    path: String,
    body: Option<Value>,
    cookie: Option<String>,
    action: &'static str,
    effect: Effect,
}

async fn arrange(app: &TestApp, site: Site) -> Arranged {
    let at = |method, path: String, body, cookie: &str, action, effect| Arranged {
        method,
        path,
        body,
        cookie: Some(cookie.to_owned()),
        action,
        effect,
    };
    match site {
        Site::CreateNetDefinition => {
            let owner = sign_in(app, "owner@example.com", "w1aw").await;
            at(
                "POST",
                "/api/net-definitions".to_owned(),
                Some(net_body("Atomic Traffic Net")),
                &owner,
                AuditAction::NetCreated.as_str(),
                Effect::NetTitled("Atomic Traffic Net"),
            )
        }
        Site::UpdateNetDefinition => {
            let owner = sign_in(app, "owner@example.com", "w1aw").await;
            let id = new_definition(app, &owner, "Monday Traffic Net").await;
            at(
                "PUT",
                format!("/api/net-definitions/{id}"),
                Some(json!({
                    "title": "Tuesday Traffic Net",
                    "netCategory": "traffic",
                    "netType": "open"
                })),
                &owner,
                AuditAction::NetUpdated.as_str(),
                Effect::DefinitionTitled(id, "Tuesday Traffic Net"),
            )
        }
        Site::SetConnections => {
            let owner = sign_in(app, "owner@example.com", "w1aw").await;
            let id = new_definition(app, &owner, "Monday Traffic Net").await;
            let (status, definition) = send_json(
                app.router(),
                "GET",
                &format!("/api/net-definitions/{id}"),
                None,
                Some(&owner),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "arranged: the definition as stored");
            let version = definition["definitionVersion"].as_i64().expect("version") as i32;
            at(
                "PUT",
                format!("/api/net-definitions/{id}/connections"),
                Some(json!({
                    "expectedDefinitionVersion": version,
                    "connections": definition["connections"],
                })),
                &owner,
                AuditAction::NetUpdated.as_str(),
                Effect::DefinitionVersionAbove(id, version),
            )
        }
        Site::DeleteNetDefinition => {
            let owner = sign_in(app, "owner@example.com", "w1aw").await;
            let id = new_definition(app, &owner, "Monday Traffic Net").await;
            at(
                "DELETE",
                format!("/api/net-definitions/{id}"),
                None,
                &owner,
                AuditAction::NetArchived.as_str(),
                Effect::DefinitionArchived(id),
            )
        }
        Site::CreateSession => {
            let token = sign_in_token(app, "visitor@example.com").await;
            Arranged {
                method: "POST",
                path: "/api/sessions".to_owned(),
                body: Some(json!({ "token": token })),
                cookie: None,
                action: AuditAction::SignedIn.as_str(),
                effect: Effect::SessionMintedFor("visitor@example.com"),
            }
        }
        Site::DeleteAccount => {
            let leaver = sign_in(app, "leaver@example.com", "k1abc").await;
            let id = account_id(&app.pool, "k1abc").await;
            at(
                "DELETE",
                "/api/accounts/me".to_owned(),
                None,
                &leaver,
                AuditAction::AccountSelfDeleted.as_str(),
                Effect::AccountDeleted(id),
            )
        }
        Site::DeleteCurrentSession => {
            let leaver = sign_in(app, "leaver@example.com", "k1abc").await;
            let id = account_id(&app.pool, "k1abc").await;
            at(
                "DELETE",
                "/api/sessions/current".to_owned(),
                None,
                &leaver,
                AuditAction::SignedOut.as_str(),
                Effect::SessionRevokedFor(id),
            )
        }
        Site::StartSession => {
            let owner = sign_in(app, "owner@example.com", "w1aw").await;
            let id = new_definition(app, &owner, "Monday Traffic Net").await;
            at(
                "POST",
                "/api/net-sessions".to_owned(),
                Some(json!({ "definitionId": id })),
                &owner,
                AuditAction::SessionStarted.as_str(),
                Effect::SessionStartedFor(id),
            )
        }
        Site::CloseSession => {
            let owner = sign_in(app, "owner@example.com", "w1aw").await;
            let id = new_definition(app, &owner, "Monday Traffic Net").await;
            let session = start(app, &owner, id).await;
            at(
                "POST",
                format!("/api/net-sessions/{session}/close"),
                None,
                &owner,
                AuditAction::SessionClosed.as_str(),
                Effect::SessionClosed(session),
            )
        }
        Site::GrantRole => {
            let owner = sign_in(app, "owner@example.com", "w1aw").await;
            let id = new_definition(app, &owner, "Monday Traffic Net").await;
            let session = start(app, &owner, id).await;
            sign_in(app, "logger@example.com", "n1cck").await;
            let logger = account_id(&app.pool, "n1cck").await;
            at(
                "POST",
                format!("/api/net-sessions/{session}/roles"),
                Some(json!({ "callsign": "n1cck", "role": "logger" })),
                &owner,
                AuditAction::RoleGranted.as_str(),
                Effect::RoleHeld(session, logger),
            )
        }
        Site::RevokeRole => {
            let owner = sign_in(app, "owner@example.com", "w1aw").await;
            let id = new_definition(app, &owner, "Monday Traffic Net").await;
            let session = start(app, &owner, id).await;
            sign_in(app, "logger@example.com", "n1cck").await;
            let (status, _) = send_json(
                app.router(),
                "POST",
                &format!("/api/net-sessions/{session}/roles"),
                Some(json!({ "callsign": "n1cck", "role": "logger" })),
                Some(&owner),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "arranged: n1cck is logger");
            let logger = account_id(&app.pool, "n1cck").await;
            at(
                "DELETE",
                format!("/api/net-sessions/{session}/roles/{logger}"),
                None,
                &owner,
                AuditAction::RoleRevoked.as_str(),
                Effect::RoleGone(session, logger),
            )
        }
        Site::ResolveAbuseReport => {
            let admin = sign_in(app, ADMIN_EMAIL, "k9adm").await;
            let report = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO abuse_reports (id, created_at, body)
                 VALUES ($1, now(), 'seeded report')",
            )
            .bind(report)
            .execute(&app.pool)
            .await
            .expect("seed an abuse report");
            at(
                "POST",
                format!("/api/admin/abuse-reports/{report}/resolve"),
                None,
                &admin,
                AdminCapability::ResolveReport.as_str(),
                Effect::ReportResolved(report),
            )
        }
        Site::DisableAccount => {
            let admin = sign_in(app, ADMIN_EMAIL, "k9adm").await;
            sign_in(app, "target@example.com", "k1abc").await;
            let target = account_id(&app.pool, "k1abc").await;
            at(
                "POST",
                format!("/api/admin/accounts/{target}/disable"),
                None,
                &admin,
                AdminCapability::DisableAccount.as_str(),
                Effect::AccountDisabled(target),
            )
        }
        Site::ReenableAccount => {
            let admin = sign_in(app, ADMIN_EMAIL, "k9adm").await;
            sign_in(app, "target@example.com", "k1abc").await;
            let target = account_id(&app.pool, "k1abc").await;
            let (status, _) = send_json(
                app.router(),
                "POST",
                &format!("/api/admin/accounts/{target}/disable"),
                None,
                Some(&admin),
            )
            .await;
            assert!(status.is_success(), "arranged: the account is disabled");
            at(
                "POST",
                format!("/api/admin/accounts/{target}/reenable"),
                None,
                &admin,
                AdminCapability::ReenableAccount.as_str(),
                Effect::AccountEnabled(target),
            )
        }
        Site::ListAbuseReports => {
            let admin = sign_in(app, ADMIN_EMAIL, "k9adm").await;
            at(
                "GET",
                "/api/admin/abuse-reports".to_owned(),
                None,
                &admin,
                AdminCapability::ViewReports.as_str(),
                Effect::ViewServed,
            )
        }
        Site::SearchObjects => {
            let admin = sign_in(app, ADMIN_EMAIL, "k9adm").await;
            at(
                "GET",
                "/api/admin/search?q=K9ADM".to_owned(),
                None,
                &admin,
                AdminCapability::SearchObjects.as_str(),
                Effect::ViewServed,
            )
        }
        Site::ListAuditLog => {
            let admin = sign_in(app, ADMIN_EMAIL, "k9adm").await;
            at(
                "GET",
                "/api/admin/audit-log".to_owned(),
                None,
                &admin,
                AdminCapability::ViewAuditLog.as_str(),
                Effect::ViewServed,
            )
        }
    }
}

/// Whether `effect` took place, read from storage, or for a view from the
/// answer's body.
async fn took_effect(pool: &PgPool, effect: &Effect, body: &Value) -> bool {
    let exists = |sql: &'static str, id: Uuid| async move {
        sqlx::query_scalar::<_, bool>(sql)
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("probe the effect")
    };
    match effect {
        Effect::NetTitled(title) => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM net_definitions WHERE title = $1)",
        )
        .bind(title)
        .fetch_one(pool)
        .await
        .expect("probe the effect"),
        Effect::DefinitionTitled(id, title) => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM net_definitions WHERE id = $1 AND title = $2)",
        )
        .bind(id)
        .bind(title)
        .fetch_one(pool)
        .await
        .expect("probe the effect"),
        Effect::DefinitionVersionAbove(id, version) => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM net_definitions
                               WHERE id = $1 AND definition_version > $2)",
        )
        .bind(id)
        .bind(version)
        .fetch_one(pool)
        .await
        .expect("probe the effect"),
        Effect::DefinitionArchived(id) => {
            exists(
                "SELECT EXISTS(SELECT 1 FROM net_definitions
                               WHERE id = $1 AND archived_at IS NOT NULL)",
                *id,
            )
            .await
        }
        Effect::SessionMintedFor(email) => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM sessions s JOIN accounts a ON a.id = s.account_id
                               WHERE a.email = $1)",
        )
        .bind(email)
        .fetch_one(pool)
        .await
        .expect("probe the effect"),
        Effect::AccountDeleted(id) => {
            exists(
                "SELECT EXISTS(SELECT 1 FROM accounts WHERE id = $1 AND deleted_at IS NOT NULL)",
                *id,
            )
            .await
        }
        Effect::SessionRevokedFor(id) => {
            exists(
                "SELECT EXISTS(SELECT 1 FROM sessions
                               WHERE account_id = $1 AND revoked_at IS NOT NULL)",
                *id,
            )
            .await
        }
        Effect::SessionStartedFor(id) => {
            exists(
                "SELECT EXISTS(SELECT 1 FROM net_sessions WHERE definition_id = $1)",
                *id,
            )
            .await
        }
        Effect::SessionClosed(id) => {
            exists(
                "SELECT EXISTS(SELECT 1 FROM net_sessions WHERE id = $1 AND lifecycle = 'closed')",
                *id,
            )
            .await
        }
        Effect::RoleHeld(session, account) | Effect::RoleGone(session, account) => {
            let held = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM net_session_roles
                               WHERE net_session_id = $1 AND account_id = $2)",
            )
            .bind(session)
            .bind(account)
            .fetch_one(pool)
            .await
            .expect("probe the effect");
            matches!(effect, Effect::RoleHeld(..)) == held
        }
        Effect::ReportResolved(id) => {
            exists(
                "SELECT EXISTS(SELECT 1 FROM abuse_reports
                               WHERE id = $1 AND resolved_at IS NOT NULL)",
                *id,
            )
            .await
        }
        Effect::AccountDisabled(id) => {
            exists(
                "SELECT EXISTS(SELECT 1 FROM accounts WHERE id = $1 AND disabled_at IS NOT NULL)",
                *id,
            )
            .await
        }
        Effect::AccountEnabled(id) => {
            exists(
                "SELECT EXISTS(SELECT 1 FROM accounts WHERE id = $1 AND disabled_at IS NULL)",
                *id,
            )
            .await
        }
        Effect::ViewServed => body.get("items").is_some(),
    }
}

async fn send(app: &TestApp, arranged: &Arranged) -> (StatusCode, Value) {
    send_json(
        app.router(),
        arranged.method,
        &arranged.path,
        arranged.body.clone(),
        arranged.cookie.as_deref(),
    )
    .await
}

/// With the audit row refused: what went wrong, if anything.
async fn refused_row_leaves_no_trace(site: Site) -> Result<(), String> {
    let app = test_app().await;
    let arranged = arrange(&app, site).await;
    refuse_audit_rows(&app.pool).await;
    let (status, body) = send(&app, &arranged).await;
    let mut wrong = Vec::new();
    if status != StatusCode::INTERNAL_SERVER_ERROR || body["type"] != "/errors/internal" {
        wrong.push(format!("answered {status} {body}, not the storage fault"));
    }
    if took_effect(&app.pool, &arranged.effect, &body).await {
        wrong.push(format!("{:?} took effect without its row", arranged.effect));
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(wrong.join("; "))
    }
}

/// Without the trigger: the action and its one row both land.
async fn allowed_row_lands_with_its_action(site: Site) -> Result<(), String> {
    let app = test_app().await;
    let arranged = arrange(&app, site).await;
    let before = audit_rows(&app.pool, arranged.action).await;
    note_transactions(&app.pool).await;
    let (status, body) = send(&app, &arranged).await;
    let mut wrong = Vec::new();
    if let Some(table) = effect_table(&arranged.effect)
        && !row_shares_a_transaction_with(&app.pool, table).await
    {
        wrong.push(format!(
            "the row and the write to {table} were separate transactions"
        ));
    }
    if !status.is_success() {
        wrong.push(format!("answered {status} {body}"));
    }
    if !took_effect(&app.pool, &arranged.effect, &body).await {
        wrong.push(format!("{:?} did not take effect", arranged.effect));
    }
    let after = audit_rows(&app.pool, arranged.action).await;
    if after != before + 1 {
        wrong.push(format!("{} rows went {before} -> {after}", arranged.action));
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(wrong.join("; "))
    }
}

#[tokio::test]
async fn an_audited_action_whose_row_is_refused_is_not_committed() {
    let mut failures = Vec::new();
    for site in EVERY_SITE {
        if let Err(why) = refused_row_leaves_no_trace(site).await {
            failures.push(format!("{site:?}: {why}"));
        }
    }
    assert!(
        failures.is_empty(),
        "an action outlived its refused audit row:\n{}",
        failures.join("\n")
    );
}

#[tokio::test]
async fn an_audited_action_and_its_row_both_land_when_nothing_refuses() {
    let mut failures = Vec::new();
    for site in EVERY_SITE {
        if let Err(why) = allowed_row_lands_with_its_action(site).await {
            failures.push(format!("{site:?}: {why}"));
        }
    }
    assert!(
        failures.is_empty(),
        "the control run failed:\n{}",
        failures.join("\n")
    );
}
