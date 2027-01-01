// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Accounts: sign-in links, sessions, consent, callsigns, profiles and the change
//! of address. Single use is proven at the database: one atomic UPDATE, not
//! read-then-write.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::accounts::AccountRepo;
use netroll_adapters::pg::consents::ConsentRepo;
use netroll_adapters::pg::email_changes::EmailChangeRepo;
use netroll_adapters::pg::magic_links::MagicLinkRepo;
use netroll_adapters::pg::sessions::SessionRepo;
use netroll_domain::auth::{
    MagicLinkVerdict, SESSION_IDLE_MILLIS, SessionVerdict, hash_token, magic_link_verdict,
    session_verdict,
};
use netroll_domain::consent::{ConsentRecord, ConsentVerdict, consent_verdict};
use netroll_domain::model::account::ProfileFields;
use netroll_domain::ports::identity::{ConfirmEmailChangeOutcome, SetCallsignOutcome};
use pg_fixtures::{HOUR_MILLIS, full_profile, migrated_pool, now_millis};
use sqlx::PgPool;

#[tokio::test]
async fn magic_link_consumption_is_single_use() {
    let (_database, pool) = migrated_pool().await;
    let repo = MagicLinkRepo::new(pool);
    let hash = hash_token(b"raw-token-1");
    let now = now_millis();

    repo.issue("op@example.com", hash, now + HOUR_MILLIS)
        .await
        .expect("issue link");

    let first = repo.consume(hash, now).await.expect("first consume query");
    let second = repo.consume(hash, now).await.expect("second consume query");

    assert_eq!(first.as_deref(), Some("op@example.com"));
    assert_eq!(second, None, "second use must be rejected by the database");
}

#[tokio::test]
async fn expired_magic_link_cannot_be_consumed() {
    let (_database, pool) = migrated_pool().await;
    let repo = MagicLinkRepo::new(pool);
    let hash = hash_token(b"raw-token-2");
    let now = now_millis();

    repo.issue("op@example.com", hash, now - HOUR_MILLIS)
        .await
        .expect("issue link");

    let consumed = repo.consume(hash, now).await.expect("consume query");
    assert_eq!(
        consumed, None,
        "the expiry guard lives in the UPDATE itself"
    );
}

#[tokio::test]
async fn consume_judges_expiry_by_the_injected_clock_not_the_database_clock() {
    let (_database, pool) = migrated_pool().await;
    let repo = MagicLinkRepo::new(pool);
    let hash = hash_token(b"raw-token-clock");
    let expires_at = now_millis() + HOUR_MILLIS;

    repo.issue("op@example.com", hash, expires_at)
        .await
        .expect("issue link");

    // The caller's clock is authoritative: at the boundary instant the
    // token is expired (matches `magic_link_verdict`), regardless of what
    // Postgres' own wall clock says.
    let at_boundary = repo
        .consume(hash, expires_at)
        .await
        .expect("boundary consume query");
    assert_eq!(at_boundary, None, "now == expires_at must refuse");

    let just_before = repo
        .consume(hash, expires_at - 1)
        .await
        .expect("consume query");
    assert_eq!(just_before.as_deref(), Some("op@example.com"));
}

#[tokio::test]
async fn stored_link_maps_to_a_domain_token_the_verdict_accepts() {
    let (_database, pool) = migrated_pool().await;
    let repo = MagicLinkRepo::new(pool);
    let hash = hash_token(b"raw-token-3");
    let now = now_millis();

    repo.issue("op@example.com", hash, now + HOUR_MILLIS)
        .await
        .expect("issue link");

    let found = repo.find(hash).await.expect("find query");
    assert_eq!(
        magic_link_verdict(found.as_ref(), now),
        MagicLinkVerdict::Valid
    );
    let missing = repo.find(hash_token(b"nope")).await.expect("find query");
    assert_eq!(
        magic_link_verdict(missing.as_ref(), now),
        MagicLinkVerdict::Invalid
    );
}

#[tokio::test]
async fn create_verified_and_attach_is_idempotent_and_marks_verification() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool.clone());
    let now = now_millis();

    let first = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("first find-or-create");
    let second = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("second find-or-create converges on the same account");

    assert_eq!(first.id, second.id, "same email must map to one account");
    assert!(
        first.email_verified_at_millis.is_some(),
        "consuming a link marks the email verified"
    );

    let methods: i64 =
        sqlx::query_scalar("SELECT count(*) FROM auth_methods WHERE account_id = $1")
            .bind(first.id)
            .fetch_one(&pool)
            .await
            .expect("count auth methods");
    assert_eq!(methods, 1, "exactly one magic-link method attaches");
}

#[tokio::test]
async fn verify_and_attach_marks_an_existing_account_verified() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool.clone());
    let now = now_millis();

    // An account that exists but was never verified (models the email-change
    // reuse path; today accounts are always created verified).
    let id = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO accounts (id, email) VALUES ($1, $2)")
        .bind(id)
        .bind("op@example.com")
        .execute(&pool)
        .await
        .expect("seed account");

    repo.verify_and_attach(id, now).await.expect("verify");

    let account = repo
        .find_by_email("op@example.com")
        .await
        .expect("query")
        .expect("account exists");
    assert!(account.email_verified_at_millis.is_some());
    let methods: i64 =
        sqlx::query_scalar("SELECT count(*) FROM auth_methods WHERE account_id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("count methods");
    assert_eq!(methods, 1);
}

#[tokio::test]
async fn find_by_email_returns_only_existing_accounts() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    assert_eq!(
        repo.find_by_email("op@example.com").await.expect("query"),
        None,
        "requesting a link must not create an account"
    );

    let created = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create");
    let found = repo
        .find_by_email("op@example.com")
        .await
        .expect("query")
        .expect("account exists after consume");
    assert_eq!(found.id, created.id);
}

#[tokio::test]
async fn recording_consent_is_idempotent_under_double_click() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let consents = ConsentRepo::new(pool.clone());
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    let record = ConsentRecord {
        terms_version: "2026-07-15".into(),
        consented_at_millis: now,
    };

    let first_inserted = consents
        .record(account.id, &record)
        .await
        .expect("first record succeeds");
    let second_inserted = consents
        .record(account.id, &record)
        .await
        .expect("second record of the same version succeeds without error");

    assert!(first_inserted, "the first record is a real insert");
    assert!(
        !second_inserted,
        "the duplicate record is a no-op the caller can distinguish"
    );

    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM account_consents WHERE account_id = $1")
            .bind(account.id)
            .fetch_one(&pool)
            .await
            .expect("count consents");
    assert_eq!(rows, 1, "double-click must not duplicate the consent row");
}

#[tokio::test]
async fn consented_versions_feed_the_domain_verdict() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let consents = ConsentRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");

    // No rows reads as unconsented.
    let none = consents
        .consented_versions(account.id)
        .await
        .expect("lookup");
    assert_eq!(
        consent_verdict(&none, "2026-07-15"),
        ConsentVerdict::ConsentRequired
    );

    // The domain-decided timestamp round-trips through storage untouched.
    consents
        .record(
            account.id,
            &ConsentRecord {
                terms_version: "2026-07-15".into(),
                consented_at_millis: 1_752_540_000_000,
            },
        )
        .await
        .expect("record consent");

    let versions = consents
        .consented_versions(account.id)
        .await
        .expect("lookup");
    assert_eq!(
        consent_verdict(&versions, "2026-07-15"),
        ConsentVerdict::Consented
    );
}

#[tokio::test]
async fn consent_to_an_older_version_does_not_satisfy_a_newer_requirement() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let consents = ConsentRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");

    // The account consented once, but to a version the server no longer
    // requires — the security property this whole story exists for.
    consents
        .record(
            account.id,
            &ConsentRecord {
                terms_version: "2025-01-01".into(),
                consented_at_millis: now,
            },
        )
        .await
        .expect("record consent to the older version");

    let versions = consents
        .consented_versions(account.id)
        .await
        .expect("lookup");
    assert_eq!(
        consent_verdict(&versions, "2026-07-15"),
        ConsentVerdict::ConsentRequired,
        "consent to an older version must not carry forward to the current one"
    );
}

#[tokio::test]
async fn sessions_round_trip_revoke_and_reject() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let sessions = SessionRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    let hash = hash_token(b"session-token");

    sessions
        .insert(account.id, hash, now, now + HOUR_MILLIS)
        .await
        .expect("insert session");

    let live = sessions
        .find(hash)
        .await
        .expect("find query")
        .expect("session exists");
    assert_eq!(live.account_id, account.id);
    assert_eq!(
        session_verdict(&live.state, SESSION_IDLE_MILLIS, now + 1),
        SessionVerdict::Valid
    );

    let newly_revoked = sessions.revoke(hash).await.expect("revoke");
    assert!(newly_revoked, "the first revoke actually flipped the row");
    let revoked = sessions
        .find(hash)
        .await
        .expect("find query")
        .expect("revoked session row still exists server-side");
    assert_eq!(
        session_verdict(&revoked.state, SESSION_IDLE_MILLIS, now + 1),
        SessionVerdict::Rejected,
        "a revoked session must never authenticate"
    );

    // A repeat revoke (e.g. a concurrent racing sign-out) is a no-op that
    // reports `false` — the caller uses this to avoid double-auditing the
    // same sign-out.
    let repeat_revoked = sessions.revoke(hash).await.expect("revoke again");
    assert!(
        !repeat_revoked,
        "a repeat revoke reports no new state change"
    );

    let unknown = sessions.find(hash_token(b"other")).await.expect("query");
    assert!(unknown.is_none());
}

#[tokio::test]
async fn set_callsign_persists_and_is_readable_by_id() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let account = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");

    let outcome = repo
        .set_callsign(account.id, "W1AW", now)
        .await
        .expect("set callsign query");
    assert_eq!(outcome, SetCallsignOutcome::Reserved);

    let found = repo
        .find_by_id(account.id)
        .await
        .expect("query")
        .expect("account exists");
    assert_eq!(found.callsign.as_deref(), Some("W1AW"));
}

#[tokio::test]
async fn reserving_a_callsign_held_by_another_account_is_taken_not_a_raw_error() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let holder = repo
        .create_verified_and_attach("holder@example.com", now)
        .await
        .expect("create holder");
    repo.set_callsign(holder.id, "W1AW", now)
        .await
        .expect("holder reserves W1AW");

    let challenger = repo
        .create_verified_and_attach("challenger@example.com", now)
        .await
        .expect("create challenger");
    let outcome = repo
        .set_callsign(challenger.id, "W1AW", now)
        .await
        .expect("set callsign query must not surface a raw sqlx::Error");
    assert_eq!(outcome, SetCallsignOutcome::Taken);
}

#[tokio::test]
async fn changing_a_callsign_frees_it_for_another_account() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let a = repo
        .create_verified_and_attach("a@example.com", now)
        .await
        .expect("create A");
    let b = repo
        .create_verified_and_attach("b@example.com", now)
        .await
        .expect("create B");

    repo.set_callsign(a.id, "W1AW", now)
        .await
        .expect("A reserves W1AW");
    repo.set_callsign(a.id, "K1ABC", now)
        .await
        .expect("A changes to K1ABC");
    let outcome = repo
        .set_callsign(b.id, "W1AW", now)
        .await
        .expect("B reserves the freed W1AW");
    assert_eq!(outcome, SetCallsignOutcome::Reserved);

    let a_now = repo
        .find_by_id(a.id)
        .await
        .expect("query")
        .expect("A exists");
    let b_now = repo
        .find_by_id(b.id)
        .await
        .expect("query")
        .expect("B exists");
    assert_eq!(a_now.callsign.as_deref(), Some("K1ABC"));
    assert_eq!(b_now.callsign.as_deref(), Some("W1AW"));
}

#[tokio::test]
async fn setting_the_callsign_an_account_already_holds_is_idempotent() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let account = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    repo.set_callsign(account.id, "W1AW", now)
        .await
        .expect("first reservation");

    let outcome = repo
        .set_callsign(account.id, "W1AW", now)
        .await
        .expect("re-setting the same held value must not self-conflict on the unique index");
    assert_eq!(outcome, SetCallsignOutcome::Reserved);
}

#[tokio::test]
async fn setting_a_callsign_for_a_nonexistent_account_is_an_error_not_a_silent_success() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    // No account created — the UPDATE matches zero rows. This must not be
    // reported as `Reserved`: a zero-row write is not a successful claim.
    let ghost_id = uuid::Uuid::now_v7();
    let result = repo.set_callsign(ghost_id, "W1AW", now).await;

    assert!(
        result.is_err(),
        "a zero-row UPDATE must surface as an error, not SetCallsignOutcome::Reserved"
    );
}

#[tokio::test]
async fn concurrent_claims_of_the_same_callsign_by_different_accounts_yield_exactly_one_winner() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let a = repo
        .create_verified_and_attach("racer-a@example.com", now)
        .await
        .expect("create A");
    let b = repo
        .create_verified_and_attach("racer-b@example.com", now)
        .await
        .expect("create B");

    let repo_a = repo.clone();
    let repo_b = repo.clone();
    let (result_a, result_b) = tokio::join!(
        async move { repo_a.set_callsign(a.id, "W1AW", now).await },
        async move { repo_b.set_callsign(b.id, "W1AW", now).await },
    );

    let outcomes = [
        result_a.expect("racing set_callsign must not surface a raw error"),
        result_b.expect("racing set_callsign must not surface a raw error"),
    ];
    let reserved_count = outcomes
        .iter()
        .filter(|o| **o == SetCallsignOutcome::Reserved)
        .count();
    let taken_count = outcomes
        .iter()
        .filter(|o| **o == SetCallsignOutcome::Taken)
        .count();
    assert_eq!(reserved_count, 1, "exactly one racer must win the claim");
    assert_eq!(taken_count, 1, "the loser must observe Taken, not an error");
}

#[tokio::test]
async fn touch_advances_the_idle_cursor() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let sessions = SessionRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    let hash = hash_token(b"session-token");
    sessions
        .insert(account.id, hash, now, now + HOUR_MILLIS)
        .await
        .expect("insert session");

    sessions.touch(hash, now + 5_000).await.expect("touch");

    let row = sessions
        .find(hash)
        .await
        .expect("query")
        .expect("session exists");
    assert_eq!(row.state.last_seen_at_millis, now + 5_000);
}

#[tokio::test]
async fn update_profile_persists_and_every_read_path_round_trips_it() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let created = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    assert_eq!(
        (
            created.display_name,
            created.location,
            created.grid,
            created.avatar_url
        ),
        (None, None, None, None),
        "a fresh account carries no profile values"
    );

    repo.update_profile(created.id, &full_profile(), now)
        .await
        .expect("update profile");

    for account in [
        repo.find_by_id(created.id)
            .await
            .expect("query")
            .expect("account exists"),
        repo.find_by_email("op@example.com")
            .await
            .expect("query")
            .expect("account exists"),
        repo.create_verified_and_attach("op@example.com", now)
            .await
            .expect("idempotent re-create returns the same account"),
    ] {
        assert_eq!(account.display_name.as_deref(), Some("Maria"));
        assert_eq!(account.location.as_deref(), Some("Hartford, CT"));
        assert_eq!(account.grid.as_deref(), Some("FN31pr"));
        assert_eq!(
            account.avatar_url.as_deref(),
            Some("https://example.com/me.png")
        );
    }
}

#[tokio::test]
async fn update_profile_with_none_clears_previously_set_fields() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let account = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    repo.update_profile(account.id, &full_profile(), now)
        .await
        .expect("populate profile");

    // PUT-replace semantics: the adapter writes exactly what it is given —
    // a None field nulls the column, no COALESCE.
    repo.update_profile(
        account.id,
        &ProfileFields {
            display_name: None,
            location: Some("Boston, MA".to_owned()),
            grid: None,
            avatar_url: None,
        },
        now,
    )
    .await
    .expect("partial replace");

    let read = repo
        .find_by_id(account.id)
        .await
        .expect("query")
        .expect("account exists");
    assert_eq!(read.display_name, None, "None clears a set field");
    assert_eq!(read.location.as_deref(), Some("Boston, MA"));
    assert_eq!(read.grid, None);
    assert_eq!(read.avatar_url, None);
}

#[tokio::test]
async fn update_profile_on_a_nonexistent_account_is_row_not_found() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let result = repo
        .update_profile(uuid::Uuid::now_v7(), &full_profile(), now)
        .await;

    assert!(
        matches!(result, Err(sqlx::Error::RowNotFound)),
        "a zero-row UPDATE must not be reported as success (1.8 review lesson), got {result:?}"
    );
}

async fn account_updated_at_millis(pool: &PgPool, account_id: uuid::Uuid) -> u64 {
    let updated_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_one(pool)
            .await
            .expect("read updated_at");
    updated_at.timestamp_millis().max(0) as u64
}

#[tokio::test]
async fn email_change_issue_and_find_round_trip_the_domain_view() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let email_changes = EmailChangeRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("old@example.com", now)
        .await
        .expect("create account");
    let hash = hash_token(b"change-token-1");
    let expires_at = now + HOUR_MILLIS;

    email_changes
        .issue(account.id, "new@example.com", hash, expires_at)
        .await
        .expect("issue token");

    let found = email_changes
        .find(hash)
        .await
        .expect("find query")
        .expect("token exists");
    assert_eq!(found.account_id, account.id);
    assert_eq!(found.new_email, "new@example.com");
    assert_eq!(found.expires_at_millis, expires_at);
    assert_eq!(found.consumed_at_millis, None);
}

#[tokio::test]
async fn confirming_an_email_change_swaps_the_email_reverifies_and_consumes_the_token() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let email_changes = EmailChangeRepo::new(pool.clone());
    let created_at = now_millis();

    let account = accounts
        .create_verified_and_attach("old@example.com", created_at)
        .await
        .expect("create account");
    let hash = hash_token(b"change-token-happy");
    email_changes
        .issue(
            account.id,
            "new@example.com",
            hash,
            created_at + HOUR_MILLIS,
        )
        .await
        .expect("issue token");

    let confirm_at = created_at + 5_000;
    let outcome = email_changes
        .confirm(hash, confirm_at)
        .await
        .expect("confirm query");
    assert_eq!(
        outcome,
        ConfirmEmailChangeOutcome::Changed {
            account_id: account.id,
            old_email: "old@example.com".to_owned(),
            new_email: "new@example.com".to_owned(),
        }
    );

    let updated = accounts
        .find_by_id(account.id)
        .await
        .expect("query")
        .expect("account exists");
    assert_eq!(updated.email, "new@example.com", "email is swapped");
    assert_eq!(
        updated.email_verified_at_millis,
        Some(confirm_at),
        "the consumed link IS the fresh verification instant"
    );
    assert_eq!(
        account_updated_at_millis(&pool, account.id).await,
        confirm_at,
        "updated_at advances to the confirm instant"
    );

    let token = email_changes
        .find(hash)
        .await
        .expect("find query")
        .expect("token row survives");
    assert_eq!(
        token.consumed_at_millis,
        Some(confirm_at),
        "the token is marked consumed at the confirm instant"
    );
}

#[tokio::test]
async fn confirming_an_email_change_revokes_only_the_accounts_own_sessions() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let sessions = SessionRepo::new(pool.clone());
    let email_changes = EmailChangeRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("old@example.com", now)
        .await
        .expect("create account");
    let bystander = accounts
        .create_verified_and_attach("bystander@example.com", now)
        .await
        .expect("create bystander");

    let session_a = hash_token(b"session-a");
    let session_b = hash_token(b"session-b");
    let bystander_session = hash_token(b"bystander-session");
    for (account_id, hash) in [
        (account.id, session_a),
        (account.id, session_b),
        (bystander.id, bystander_session),
    ] {
        sessions
            .insert(account_id, hash, now, now + HOUR_MILLIS)
            .await
            .expect("insert session");
    }

    let hash = hash_token(b"change-token-sessions");
    email_changes
        .issue(account.id, "new@example.com", hash, now + HOUR_MILLIS)
        .await
        .expect("issue token");
    email_changes
        .confirm(hash, now + 1)
        .await
        .expect("confirm query");

    for revoked in [session_a, session_b] {
        let row = sessions
            .find(revoked)
            .await
            .expect("query")
            .expect("session row exists");
        assert_eq!(
            session_verdict(&row.state, SESSION_IDLE_MILLIS, now + 2),
            SessionVerdict::Rejected,
            "the account's own sessions are all revoked"
        );
    }
    let bystander_row = sessions
        .find(bystander_session)
        .await
        .expect("query")
        .expect("bystander session exists");
    assert_eq!(
        session_verdict(&bystander_row.state, SESSION_IDLE_MILLIS, now + 2),
        SessionVerdict::Valid,
        "a bystander's session must be untouched"
    );
}

#[tokio::test]
async fn confirming_an_email_change_is_single_use() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let email_changes = EmailChangeRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("old@example.com", now)
        .await
        .expect("create account");
    let hash = hash_token(b"change-token-race");
    email_changes
        .issue(account.id, "new@example.com", hash, now + HOUR_MILLIS)
        .await
        .expect("issue token");

    let first = email_changes.confirm(hash, now + 1).await.expect("first");
    let second = email_changes.confirm(hash, now + 2).await.expect("second");

    assert!(
        matches!(first, ConfirmEmailChangeOutcome::Changed { .. }),
        "first confirm changes the email, got {first:?}"
    );
    assert_eq!(
        second,
        ConfirmEmailChangeOutcome::NotConsumable,
        "the second confirm of a consumed token is refused"
    );
}

#[tokio::test]
async fn confirming_a_second_pending_token_reports_the_email_the_first_swap_just_set_as_old() {
    // Multiple pending tokens per account coexist by design (no per-account
    // uniqueness — Dev Notes). Confirming the first retargets the account;
    // confirming the second must report the address the FIRST confirm just
    // set as "old" — never the account's original email from before either
    // token was issued. A pre-transaction read of "old email" would go
    // stale exactly here; `confirm` reads it inside its own transaction.
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let email_changes = EmailChangeRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("original@example.com", now)
        .await
        .expect("create account");

    let hash_first = hash_token(b"change-token-sibling-first");
    let hash_second = hash_token(b"change-token-sibling-second");
    email_changes
        .issue(
            account.id,
            "middle@example.com",
            hash_first,
            now + HOUR_MILLIS,
        )
        .await
        .expect("issue first token");
    email_changes
        .issue(
            account.id,
            "final@example.com",
            hash_second,
            now + HOUR_MILLIS,
        )
        .await
        .expect("issue second token");

    let first = email_changes
        .confirm(hash_first, now + 1)
        .await
        .expect("confirm first");
    assert_eq!(
        first,
        ConfirmEmailChangeOutcome::Changed {
            account_id: account.id,
            old_email: "original@example.com".to_owned(),
            new_email: "middle@example.com".to_owned(),
        }
    );

    let second = email_changes
        .confirm(hash_second, now + 2)
        .await
        .expect("confirm second");
    assert_eq!(
        second,
        ConfirmEmailChangeOutcome::Changed {
            account_id: account.id,
            old_email: "middle@example.com".to_owned(),
            new_email: "final@example.com".to_owned(),
        },
        "the second swap's 'old' email is what the account held just before IT, not the original"
    );
}

#[tokio::test]
async fn confirming_to_an_email_another_account_holds_is_taken_and_rolls_back_whole() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let sessions = SessionRepo::new(pool.clone());
    let email_changes = EmailChangeRepo::new(pool);
    let now = now_millis();

    let account_a = accounts
        .create_verified_and_attach("a@example.com", now)
        .await
        .expect("create A");
    // Account B already holds the address A wants to move to.
    accounts
        .create_verified_and_attach("taken@example.com", now)
        .await
        .expect("create B holding the target email");

    let session_a = hash_token(b"a-session");
    sessions
        .insert(account_a.id, session_a, now, now + HOUR_MILLIS)
        .await
        .expect("insert A's session");

    let hash = hash_token(b"change-token-taken");
    email_changes
        .issue(account_a.id, "taken@example.com", hash, now + HOUR_MILLIS)
        .await
        .expect("issue token");

    let outcome = email_changes
        .confirm(hash, now + 1)
        .await
        .expect("confirm query must not surface a raw sqlx error");
    assert_eq!(outcome, ConfirmEmailChangeOutcome::EmailTaken);

    // The whole transaction rolled back: email unchanged, token unconsumed
    // (retryable after the address frees), sessions still live.
    let a_now = accounts
        .find_by_id(account_a.id)
        .await
        .expect("query")
        .expect("A exists");
    assert_eq!(a_now.email, "a@example.com", "A's email is unchanged");

    let token = email_changes
        .find(hash)
        .await
        .expect("find")
        .expect("token exists");
    assert_eq!(
        token.consumed_at_millis, None,
        "the token stays unconsumed so the user may retry"
    );

    let row = sessions
        .find(session_a)
        .await
        .expect("query")
        .expect("A's session exists");
    assert_eq!(
        session_verdict(&row.state, SESSION_IDLE_MILLIS, now + 2),
        SessionVerdict::Valid,
        "A's sessions must NOT be revoked on the rolled-back change"
    );
}

#[tokio::test]
async fn confirming_an_expired_email_change_token_is_not_consumable() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let email_changes = EmailChangeRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("old@example.com", now)
        .await
        .expect("create account");
    let hash = hash_token(b"change-token-expired");
    let expires_at = now + HOUR_MILLIS;
    email_changes
        .issue(account.id, "new@example.com", hash, expires_at)
        .await
        .expect("issue token");

    // Expiry is judged against the injected clock, never the DB clock: at
    // the boundary instant the token is refused (the clock-drift rule).
    let outcome = email_changes
        .confirm(hash, expires_at)
        .await
        .expect("confirm query");
    assert_eq!(outcome, ConfirmEmailChangeOutcome::NotConsumable);

    let a_now = accounts
        .find_by_id(account.id)
        .await
        .expect("query")
        .expect("account exists");
    assert_eq!(
        a_now.email, "old@example.com",
        "expired confirm changes nothing"
    );
}
