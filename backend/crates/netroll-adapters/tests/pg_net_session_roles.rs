// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Role grants in a session.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::accounts::AccountRepo;
use netroll_adapters::pg::net_session_roles::NetSessionRoleRepo;
use netroll_domain::authz::Role;
use netroll_domain::ports::live::{RevokeOutcome, RoleGrant};
use pg_fixtures::{migrated_pool, now_millis, seed_account, seed_role_fixture};

#[tokio::test]
async fn grant_then_find_role_round_trips_the_granted_role() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let (session, staff) = seed_role_fixture(&pool, "roundtrip").await;

    roles
        .grant(session, staff, Role::Logger, staff)
        .await
        .expect("grant");

    let found = roles.find_role(session, staff).await.expect("find");
    assert_eq!(found, Some(Role::Logger));
}

#[tokio::test]
async fn re_granting_overwrites_the_existing_role() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let (session, staff) = seed_role_fixture(&pool, "upsert").await;

    roles
        .grant(session, staff, Role::Relay, staff)
        .await
        .expect("first grant");
    roles
        .grant(session, staff, Role::NetControl, staff)
        .await
        .expect("re-grant upserts");

    assert_eq!(
        roles.find_role(session, staff).await.expect("find"),
        Some(Role::NetControl),
        "the re-grant overwrote the earlier role, not inserted a second row"
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM net_session_roles WHERE account_id = $1")
            .bind(staff)
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(count, 1, "the (session, account) key kept exactly one row");
}

#[tokio::test]
async fn find_role_misses_return_none() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let (session, staff) = seed_role_fixture(&pool, "miss").await;

    // No grant yet.
    assert_eq!(roles.find_role(session, staff).await.expect("find"), None);

    // An ungranted stranger on a session with a grant still misses.
    let stranger = seed_account(&pool, "stranger-miss@example.com").await;
    roles
        .grant(session, staff, Role::Logger, staff)
        .await
        .expect("grant");
    assert_eq!(
        roles.find_role(session, stranger).await.expect("find"),
        None
    );
}

#[tokio::test]
async fn revoke_removes_a_grant_and_reports_whether_one_existed() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let (session, staff) = seed_role_fixture(&pool, "revoke").await;

    roles
        .grant(session, staff, Role::Logger, staff)
        .await
        .expect("grant");
    assert_eq!(
        roles.revoke(session, staff).await.expect("revoke"),
        RevokeOutcome::Revoked
    );
    assert_eq!(roles.find_role(session, staff).await.expect("find"), None);

    // A second revoke of the now-absent grant is NotAMember (the API maps this
    // to a 404, symmetric with remove_owner).
    assert_eq!(
        roles.revoke(session, staff).await.expect("revoke"),
        RevokeOutcome::NotAMember
    );
}

#[tokio::test]
async fn revoke_if_role_only_deletes_a_matching_role_and_reports_a_mismatch() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let (session, staff) = seed_role_fixture(&pool, "revoke-if-role").await;

    roles
        .grant(session, staff, Role::Logger, staff)
        .await
        .expect("grant");

    // A stale expectation (Relay) does not match the stored role (Logger) —
    // this is the TOCTOU-closing compare-and-delete (review finding): a
    // concurrent grant could have changed the row after the caller's
    // authorization decision was made from an earlier read.
    assert_eq!(
        roles
            .revoke_if_role(session, staff, Role::Relay)
            .await
            .expect("revoke_if_role"),
        RevokeOutcome::NotAMember,
        "a mismatched expected role must not delete the row"
    );
    assert_eq!(
        roles.find_role(session, staff).await.expect("find"),
        Some(Role::Logger),
        "the actual grant survives a mismatched compare-and-delete"
    );

    // The matching expectation deletes it.
    assert_eq!(
        roles
            .revoke_if_role(session, staff, Role::Logger)
            .await
            .expect("revoke_if_role"),
        RevokeOutcome::Revoked
    );
    assert_eq!(roles.find_role(session, staff).await.expect("find"), None);
}

#[tokio::test]
async fn a_grant_is_scoped_to_its_own_session() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let (session_a, staff) = seed_role_fixture(&pool, "scope-a").await;
    let (session_b, _other_staff) = seed_role_fixture(&pool, "scope-b").await;

    // Grant Logger on session A only.
    roles
        .grant(session_a, staff, Role::Logger, staff)
        .await
        .expect("grant on A");

    assert_eq!(
        roles.find_role(session_a, staff).await.expect("find A"),
        Some(Role::Logger)
    );
    // The SAME account resolves to no grant on session B — cross-net isolation
    // by construction, no special case.
    assert_eq!(
        roles.find_role(session_b, staff).await.expect("find B"),
        None
    );
}

#[tokio::test]
async fn list_grants_returns_each_grant_with_its_callsign_stably_ordered() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let accounts = AccountRepo::new(pool.clone());
    let (session, first) = seed_role_fixture(&pool, "list-grants").await;
    let now = now_millis();
    accounts
        .set_callsign(first, "W1AW", now)
        .await
        .expect("first callsign");
    // A second grantee WITHOUT a callsign — the join must still return the row,
    // with callsign None (a callsign is a first-class optional).
    let second = seed_account(&pool, "list-grants-second@example.com").await;

    // The grantor (recorded as granted_by) is `first`; grant Relay then Logger.
    roles
        .grant(session, first, Role::Relay, first)
        .await
        .expect("grant first");
    roles
        .grant(session, second, Role::Logger, first)
        .await
        .expect("grant second");

    // Both grants land at effectively the same instant under `DEFAULT now()`,
    // so insertion order alone can't prove the `ORDER BY created_at,
    // account_id` clause is doing the ordering (vs. e.g. an incidental
    // physical/insertion order). Backdate `second`'s `created_at` explicitly
    // BEFORE `first`'s, then assert the returned Vec's actual sequence
    // reverses accordingly — this is the only way to prove the query orders
    // by `created_at` rather than by insertion order ("stably ordered").
    sqlx::query!(
        "UPDATE net_session_roles SET created_at = created_at - interval '2 seconds'
         WHERE net_session_id = $1 AND account_id = $2",
        session,
        second,
    )
    .execute(&pool)
    .await
    .expect("backdate second grant's created_at");

    let grants = roles.list_grants(session).await.expect("list grants");
    assert_eq!(grants.len(), 2, "both explicit grants are listed");

    // `second` now has the EARLIER `created_at`, so it must sort first — this
    // is the assertion the story's "stably ordered" requirement actually
    // needs and the prior HashMap-based check never made.
    assert_eq!(
        grants[0].account_id, second,
        "the backdated grant sorts first by created_at"
    );
    assert_eq!(
        grants[1].account_id, first,
        "the later-created_at grant sorts second"
    );

    let first_grant = &grants[1];
    assert_eq!(first_grant.callsign, Some("W1AW".to_owned()));
    assert_eq!(first_grant.role, Role::Relay);
    assert_eq!(first_grant.granted_by, Some(first));
    let second_grant = &grants[0];
    assert_eq!(
        second_grant.callsign, None,
        "a grantee without a callsign still lists, with callsign None"
    );
    assert_eq!(second_grant.role, Role::Logger);
}

#[tokio::test]
async fn list_grants_breaks_a_created_at_tie_by_account_id() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let (session, first) = seed_role_fixture(&pool, "list-grants-tie").await;
    let second = seed_account(&pool, "list-grants-tie-second@example.com").await;

    roles
        .grant(session, first, Role::Relay, first)
        .await
        .expect("grant first");
    roles
        .grant(session, second, Role::Logger, first)
        .await
        .expect("grant second");

    // Force an exact `created_at` tie between the two grants, so the ONLY
    // thing that can determine order is the `account_id` tiebreaker named in
    // the account-id tiebreaker precedent.
    sqlx::query!(
        "UPDATE net_session_roles SET created_at = now() WHERE net_session_id = $1",
        session,
    )
    .execute(&pool)
    .await
    .expect("force a created_at tie");

    let grants = roles.list_grants(session).await.expect("list grants");
    assert_eq!(grants.len(), 2);
    let expected_first = std::cmp::min(first, second);
    let expected_second = std::cmp::max(first, second);
    assert_eq!(
        grants[0].account_id, expected_first,
        "on a created_at tie, the lower account_id sorts first"
    );
    assert_eq!(grants[1].account_id, expected_second);
}

#[tokio::test]
async fn list_grants_is_empty_for_a_session_with_no_explicit_grants() {
    let (_database, pool) = migrated_pool().await;
    let roles = NetSessionRoleRepo::new(pool.clone());
    let (session, _staff) = seed_role_fixture(&pool, "list-grants-empty").await;

    // The owner is NEVER stored as a grant — a session whose only staff is
    // its derived owner lists ZERO explicit grants.
    let grants = roles.list_grants(session).await.expect("list grants");
    assert_eq!(grants, Vec::<RoleGrant>::new());
}
