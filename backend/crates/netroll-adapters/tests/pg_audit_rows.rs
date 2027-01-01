// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! An action that changes nothing leaves no audit row.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::accounts::AccountRepo;
use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::net_session_roles::NetSessionRoleRepo;
use netroll_adapters::pg::sessions::SessionRepo;
use netroll_domain::auth::hash_token;
use netroll_domain::authz::Role;
use netroll_domain::ports::identity::SoftDeleteOutcome;
use netroll_domain::ports::live::{CloseOutcome, RevokeOutcome, StartOutcome};
use pg_fixtures::{
    HOUR_MILLIS, echolink_connections, migrated_pool, now_millis, seed_definition,
    seed_role_fixture,
};
use sqlx::PgPool;

/// an audited write records a row only on the outcome that changed something.
async fn audit_row_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(pool)
        .await
        .expect("count audit rows")
}

fn audit_entry_by(actor: uuid::Uuid, action: &str) -> netroll_domain::audit::AuditEntry {
    netroll_domain::audit::AuditEntry {
        actor_account_id: actor,
        action: action.to_owned(),
        target_type: None,
        target_id: None,
        metadata: None,
        context_session_id: None,
        context_definition_id: None,
    }
}

#[tokio::test]
async fn a_role_revoke_that_removes_nothing_records_no_audit_row() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let (session, staff) = seed_role_fixture(&pool, "revoke-audited").await;
    roles
        .grant(session, staff, Role::Logger, staff)
        .await
        .expect("grant");
    let entry = audit_entry_by(staff, "role-revoked");

    let outcome = roles
        .revoke_if_role_audited(
            session,
            staff,
            Role::Relay,
            now_millis(),
            Some(entry.clone()),
        )
        .await
        .expect("mismatched revoke");
    assert_eq!(outcome, RevokeOutcome::NotAMember);
    assert_eq!(audit_row_count(&pool).await, 0, "nothing was revoked");

    let outcome = roles
        .revoke_if_role_audited(session, staff, Role::Logger, now_millis(), Some(entry))
        .await
        .expect("matching revoke");
    assert_eq!(outcome, RevokeOutcome::Revoked);
    assert_eq!(audit_row_count(&pool).await, 1);
}

#[tokio::test]
async fn a_repeat_session_revoke_and_a_repeat_self_delete_record_no_second_audit_row() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let sessions = SessionRepo::new(pool.clone());
    let now = now_millis();
    let account = accounts
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    let hash = hash_token(b"audited-session-token");
    sessions
        .insert(account.id, hash, now, now + HOUR_MILLIS)
        .await
        .expect("insert session");

    let signed_out = audit_entry_by(account.id, "signed-out");
    assert!(
        sessions
            .revoke_audited(hash, now, Some(signed_out.clone()))
            .await
            .expect("revoke")
    );
    assert!(
        !sessions
            .revoke_audited(hash, now, Some(signed_out))
            .await
            .expect("revoke again")
    );
    assert_eq!(audit_row_count(&pool).await, 1, "one sign-out, one row");

    let deleted = audit_entry_by(account.id, "account-self-deleted");
    assert_eq!(
        accounts
            .soft_delete_audited(account.id, now, Some(deleted.clone()))
            .await
            .expect("delete"),
        SoftDeleteOutcome::Deleted
    );
    assert_eq!(
        accounts
            .soft_delete_audited(account.id, now + 1, Some(deleted))
            .await
            .expect("again"),
        SoftDeleteOutcome::AlreadyPending
    );
    assert_eq!(
        audit_row_count(&pool).await,
        2,
        "one deletion, one more row"
    );
}

#[tokio::test]
async fn a_connection_save_that_loses_its_version_check_records_no_audit_row() {
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _log, definition) = seed_definition(&pool, "stale-save@example.com").await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let owner = definition.owner_account_ids[0];
    let entry = audit_entry_by(owner, "net-updated");

    let stale = defs
        .update_connections_audited(
            definition.id,
            definition.definition_version + 1,
            &echolink_connections(),
            now_millis(),
            Some(entry.clone()),
        )
        .await
        .expect("a stale save is an outcome, not an error");
    assert!(stale.is_none(), "arranged: the version check was lost");
    assert_eq!(audit_row_count(&pool).await, 0, "nothing was saved");

    let saved = defs
        .update_connections_audited(
            definition.id,
            definition.definition_version,
            &echolink_connections(),
            now_millis(),
            Some(entry),
        )
        .await
        .expect("the current version saves");
    assert!(saved.is_some(), "arranged: the save landed");
    assert_eq!(audit_row_count(&pool).await, 1);
}

#[tokio::test]
async fn a_repeat_archive_records_no_second_audit_row() {
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _log, definition) = seed_definition(&pool, "re-archive@example.com").await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let entry = audit_entry_by(definition.owner_account_ids[0], "net-archived");

    assert!(
        defs.archive_audited(definition.id, now_millis(), Some(entry.clone()))
            .await
            .expect("archive")
    );
    assert_eq!(audit_row_count(&pool).await, 1, "one archive, one row");
    assert!(
        !defs
            .archive_audited(definition.id, now_millis(), Some(entry))
            .await
            .expect("archive again")
    );
    assert_eq!(
        audit_row_count(&pool).await,
        1,
        "the repeat archived nothing"
    );
}

#[tokio::test]
async fn a_refused_start_records_no_audit_row() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "refused-start@example.com").await;
    let owner = definition.owner_account_ids[0];
    let started = |_session: uuid::Uuid| Some(audit_entry_by(owner, "session-started"));

    let first = sessions
        .start_audited(&definition, Some(owner), None, now_millis(), started)
        .await
        .expect("first start");
    assert!(matches!(first, StartOutcome::Started(_)));
    assert_eq!(audit_row_count(&pool).await, 1, "one start, one row");

    let second = sessions
        .start_audited(&definition, Some(owner), None, now_millis(), started)
        .await
        .expect("a second start is an outcome");
    assert!(matches!(second, StartOutcome::AlreadyLive));
    // Today the `expect` above is this arm's real check: the unique violation
    // aborts the transaction, so nothing can be appended in it. The count
    // guards a rewrite that refuses without an error (`ON CONFLICT DO NOTHING`).
    assert_eq!(audit_row_count(&pool).await, 1, "already live: no row");

    let (archived_sessions, _log, archived) =
        seed_definition(&pool, "refused-start-archived@example.com").await;
    assert!(
        NetDefinitionRepo::new(pool.clone())
            .archive(archived.id, now_millis())
            .await
            .expect("archive")
    );
    let third = archived_sessions
        .start_audited(&archived, Some(owner), None, now_millis(), started)
        .await
        .expect("a start on an archived net is an outcome");
    assert!(matches!(third, StartOutcome::DefinitionArchived));
    assert_eq!(audit_row_count(&pool).await, 1, "archived: no row");
}

#[tokio::test]
async fn a_refused_close_records_no_audit_row() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "refused-close@example.com").await;
    let owner = definition.owner_account_ids[0];
    let entry = audit_entry_by(owner, "session-closed");
    let started_at = now_millis();
    let StartOutcome::Started(row) = sessions
        .start(&definition, Some(owner), None, started_at)
        .await
        .expect("start")
    else {
        panic!("arranged: a live session");
    };

    let missing = sessions
        .close_audited(
            uuid::Uuid::now_v7(),
            started_at + 1,
            Some(owner),
            Some(entry.clone()),
        )
        .await
        .expect("closing no session is an outcome");
    assert!(matches!(missing, CloseOutcome::Missing));
    assert_eq!(audit_row_count(&pool).await, 0, "no session, no row");

    let closed = sessions
        .close_audited(row.id, started_at + 1, Some(owner), Some(entry.clone()))
        .await
        .expect("close");
    assert!(matches!(closed, CloseOutcome::Closed(_)));
    assert_eq!(audit_row_count(&pool).await, 1, "one close, one row");

    let again = sessions
        .close_audited(row.id, started_at + 2, Some(owner), Some(entry))
        .await
        .expect("a repeat close is an outcome");
    assert!(matches!(again, CloseOutcome::NotLive));
    assert_eq!(audit_row_count(&pool).await, 1, "not live: no row");
}
