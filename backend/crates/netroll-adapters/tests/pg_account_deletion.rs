// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Self-deletion, the window to undo it, and the sweep that erases what is past it.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::accounts::AccountRepo;
use netroll_adapters::pg::consents::ConsentRepo;
use netroll_adapters::pg::email_changes::EmailChangeRepo;
use netroll_adapters::pg::sessions::SessionRepo;
use netroll_domain::auth::{SESSION_IDLE_MILLIS, SessionVerdict, hash_token, session_verdict};
use netroll_domain::consent::ConsentRecord;
use netroll_domain::deletion::{DeletionVerdict, deletion_verdict};
use netroll_domain::model::account::ProfileFields;
use netroll_domain::ports::identity::SoftDeleteOutcome;
use pg_fixtures::{HOUR_MILLIS, full_profile, migrated_pool, now_millis};

const GRACE_MILLIS: u64 = 15 * 60 * 1000;

#[tokio::test]
async fn deleted_at_round_trips_through_both_read_paths() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let account = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    // A live account reads None on both paths.
    assert_eq!(
        account.deleted_at_millis, None,
        "fresh account is not pending"
    );
    assert_eq!(
        repo.find_by_id(account.id)
            .await
            .expect("query")
            .expect("account exists")
            .deleted_at_millis,
        None
    );

    repo.soft_delete(account.id, now)
        .await
        .expect("soft delete");

    assert_eq!(
        repo.find_by_id(account.id)
            .await
            .expect("query")
            .expect("account exists")
            .deleted_at_millis,
        Some(now),
        "find_by_id surfaces the pending instant"
    );
    assert_eq!(
        repo.find_by_email("op@example.com")
            .await
            .expect("query")
            .expect("account exists")
            .deleted_at_millis,
        Some(now),
        "find_by_email surfaces the pending instant"
    );
}

#[tokio::test]
async fn soft_delete_marks_pending_and_revokes_only_the_accounts_own_sessions() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let sessions = SessionRepo::new(pool);
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    let bystander = accounts
        .create_verified_and_attach("bystander@example.com", now)
        .await
        .expect("create bystander");

    let session_a = hash_token(b"del-session-a");
    let session_b = hash_token(b"del-session-b");
    let bystander_session = hash_token(b"del-bystander-session");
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

    let outcome = accounts
        .soft_delete(account.id, now + 1)
        .await
        .expect("soft delete");
    assert_eq!(outcome, SoftDeleteOutcome::Deleted);

    // Both of the account's sessions are revoked; the bystander's is not.
    for revoked in [session_a, session_b] {
        let row = sessions
            .find(revoked)
            .await
            .expect("query")
            .expect("session row exists");
        assert_eq!(
            session_verdict(&row.state, SESSION_IDLE_MILLIS, now + 2),
            SessionVerdict::Rejected,
            "the account's own sessions are all revoked on delete"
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
async fn soft_delete_is_idempotent_and_never_extends_the_grace_window() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let account = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");

    let first = repo
        .soft_delete(account.id, now)
        .await
        .expect("first delete");
    assert_eq!(first, SoftDeleteOutcome::Deleted);

    // A second delete much later must NOT move deleted_at — re-deleting an
    // already-pending account cannot extend the recovery window.
    let second = repo
        .soft_delete(account.id, now + 10 * GRACE_MILLIS)
        .await
        .expect("second delete");
    assert_eq!(second, SoftDeleteOutcome::AlreadyPending);
    assert_eq!(
        repo.find_by_id(account.id)
            .await
            .expect("query")
            .expect("account exists")
            .deleted_at_millis,
        Some(now),
        "the original pending instant is preserved (no window extension)"
    );
}

#[tokio::test]
async fn soft_delete_of_a_nonexistent_account_is_row_not_found() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);

    let result = repo.soft_delete(uuid::Uuid::now_v7(), now_millis()).await;
    assert!(
        matches!(result, Err(sqlx::Error::RowNotFound)),
        "an absent account must be distinguished from an idempotent no-op, got {result:?}"
    );
}

#[tokio::test]
async fn signing_back_in_clears_the_pending_deletion_and_preserves_state() {
    let (_database, pool) = migrated_pool().await;
    let repo = AccountRepo::new(pool);
    let now = now_millis();

    let account = repo
        .create_verified_and_attach("op@example.com", now)
        .await
        .expect("create account");
    repo.set_callsign(account.id, "W1AW", now)
        .await
        .expect("reserve callsign");
    repo.update_profile(account.id, &full_profile(), now)
        .await
        .expect("populate profile");

    repo.soft_delete(account.id, now)
        .await
        .expect("soft delete");
    assert_eq!(
        repo.find_by_id(account.id)
            .await
            .expect("query")
            .expect("account exists")
            .deleted_at_millis,
        Some(now)
    );

    // Undelete = the existing verify-and-attach sign-in path clears deleted_at.
    repo.verify_and_attach(account.id, now + 5_000)
        .await
        .expect("sign back in");

    let restored = repo
        .find_by_id(account.id)
        .await
        .expect("query")
        .expect("account exists");
    assert_eq!(
        restored.deleted_at_millis, None,
        "signing back in clears the pending deletion (undelete)"
    );
    assert_eq!(
        restored.callsign.as_deref(),
        Some("W1AW"),
        "callsign intact"
    );
    assert_eq!(
        restored.display_name.as_deref(),
        Some("Maria"),
        "profile intact"
    );
}

#[tokio::test]
async fn finalize_deletions_sweeps_only_past_window_accounts_and_cascades() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let sessions = SessionRepo::new(pool.clone());
    let email_changes = EmailChangeRepo::new(pool.clone());
    let consents = ConsentRepo::new(pool.clone());
    let now = now_millis();

    let live = accounts
        .create_verified_and_attach("live@example.com", now)
        .await
        .expect("create live");
    let in_window = accounts
        .create_verified_and_attach("inwindow@example.com", now)
        .await
        .expect("create in-window");
    let past_window = accounts
        .create_verified_and_attach("pastwindow@example.com", now)
        .await
        .expect("create past-window");

    // Soft-delete two: one still inside the window, one past it.
    accounts
        .soft_delete(in_window.id, now - GRACE_MILLIS / 2)
        .await
        .expect("soft delete in-window");
    accounts
        .soft_delete(past_window.id, now - GRACE_MILLIS - 1)
        .await
        .expect("soft delete past-window");

    // Give the past-window account a child row in each cascade table.
    sessions
        .insert(
            past_window.id,
            hash_token(b"pw-session"),
            now,
            now + HOUR_MILLIS,
        )
        .await
        .expect("seed session");
    email_changes
        .issue(
            past_window.id,
            "pw-new@example.com",
            hash_token(b"pw-change"),
            now + HOUR_MILLIS,
        )
        .await
        .expect("seed email-change token");
    consents
        .record(
            past_window.id,
            &ConsentRecord {
                terms_version: "2026-07-15".into(),
                consented_at_millis: now,
            },
        )
        .await
        .expect("seed consent");

    let finalized = accounts
        .finalize_deletions(now, GRACE_MILLIS)
        .await
        .expect("finalize sweep");
    assert_eq!(finalized, 1, "exactly the past-window account is finalized");

    assert!(
        accounts
            .find_by_id(past_window.id)
            .await
            .expect("query")
            .is_none(),
        "the past-window account is hard-deleted"
    );
    assert!(
        accounts
            .find_by_id(in_window.id)
            .await
            .expect("query")
            .is_some(),
        "the in-window account survives the sweep"
    );
    assert!(
        accounts.find_by_id(live.id).await.expect("query").is_some(),
        "the live account survives the sweep"
    );

    // The past-window account's children cascaded away.
    let orphan_sessions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE account_id = $1")
            .bind(past_window.id)
            .fetch_one(&pool)
            .await
            .expect("count sessions");
    let orphan_tokens: i64 =
        sqlx::query_scalar("SELECT count(*) FROM email_change_tokens WHERE account_id = $1")
            .bind(past_window.id)
            .fetch_one(&pool)
            .await
            .expect("count tokens");
    let orphan_consents: i64 =
        sqlx::query_scalar("SELECT count(*) FROM account_consents WHERE account_id = $1")
            .bind(past_window.id)
            .fetch_one(&pool)
            .await
            .expect("count consents");
    assert_eq!(
        (orphan_sessions, orphan_tokens, orphan_consents),
        (0, 0, 0),
        "the finalized account's child rows cascade away"
    );
}

#[tokio::test]
async fn finalize_account_hard_deletes_a_pending_account_but_guards_a_live_one() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let sessions = SessionRepo::new(pool.clone());
    let now = now_millis();

    let pending = accounts
        .create_verified_and_attach("pending@example.com", now)
        .await
        .expect("create pending");
    let live = accounts
        .create_verified_and_attach("live@example.com", now)
        .await
        .expect("create live");
    accounts
        .soft_delete(pending.id, now)
        .await
        .expect("soft delete");
    sessions
        .insert(
            pending.id,
            hash_token(b"fa-session"),
            now,
            now + HOUR_MILLIS,
        )
        .await
        .expect("seed session");

    // A live account is guarded: finalize_account refuses to delete it.
    assert!(
        !accounts
            .finalize_account(live.id)
            .await
            .expect("finalize live"),
        "finalize_account must not hard-delete a live (non-pending) account"
    );
    assert!(
        accounts.find_by_id(live.id).await.expect("query").is_some(),
        "the live account survives"
    );

    // The pending account is hard-deleted, its child session cascades away.
    assert!(
        accounts
            .finalize_account(pending.id)
            .await
            .expect("finalize pending"),
        "finalize_account deletes a pending account"
    );
    assert!(
        accounts
            .find_by_id(pending.id)
            .await
            .expect("query")
            .is_none(),
        "the pending account is gone"
    );
    let orphan_sessions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE account_id = $1")
            .bind(pending.id)
            .fetch_one(&pool)
            .await
            .expect("count sessions");
    assert_eq!(
        orphan_sessions, 0,
        "the finalized account's session cascades away"
    );
}

/// Proves the two independent finalize paths race harmlessly for real rather
/// than by assertion in prose: both call idempotent DELETEs guarded on
/// `deleted_at IS NOT NULL`. The background sweep (`finalize_deletions`) and
/// finalize-on-
/// access (`finalize_account`) fired concurrently at the SAME past-window
/// row must not error, double-cascade, or leave the row in an inconsistent
/// state. Bare autocommit DELETEs under Postgres's default READ COMMITTED
/// serialize at the row lock: whichever loses the race simply affects zero
/// rows, never an error.
#[tokio::test]
async fn concurrent_finalize_sweep_and_finalize_on_access_race_harmlessly() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let sessions = SessionRepo::new(pool.clone());
    let now = now_millis();

    let past_window = accounts
        .create_verified_and_attach("racer@example.com", now)
        .await
        .expect("create past-window account");
    accounts
        .soft_delete(past_window.id, now - GRACE_MILLIS - 1)
        .await
        .expect("soft delete past the window");
    sessions
        .insert(
            past_window.id,
            hash_token(b"racer-session"),
            now,
            now + HOUR_MILLIS,
        )
        .await
        .expect("seed session");

    let sweep_accounts = accounts.clone();
    let access_accounts = accounts.clone();
    let account_id = past_window.id;

    // Fire the bulk sweep and the single-row finalize-on-access concurrently
    // against the same row via separate pool connections.
    let (sweep_result, access_result) = tokio::join!(
        async move { sweep_accounts.finalize_deletions(now, GRACE_MILLIS).await },
        async move { access_accounts.finalize_account(account_id).await },
    );

    let finalized_count = sweep_result.expect("sweep must not error under the race");
    let access_deleted = access_result.expect("finalize_account must not error under the race");

    // Exactly one row existed and exactly one path can have removed it —
    // never both claiming success, never both claiming nothing happened.
    assert_eq!(
        (finalized_count, access_deleted),
        if access_deleted {
            (0, true)
        } else {
            (1, false)
        },
        "exactly one of the two racing finalize paths reports removing the row"
    );

    assert!(
        accounts
            .find_by_id(past_window.id)
            .await
            .expect("query")
            .is_none(),
        "the account is gone regardless of which path won the race"
    );
    let orphan_sessions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE account_id = $1")
            .bind(past_window.id)
            .fetch_one(&pool)
            .await
            .expect("count sessions");
    assert_eq!(
        orphan_sessions, 0,
        "the child session cascaded away exactly once, not left orphaned or double-deleted"
    );
}

/// "Disabling does not hard-delete data": neither finalize path may
/// hard-delete an account that is
/// `disabled_at`-set, even once its INDEPENDENT self-deletion grace window
/// has elapsed — otherwise an admin's disable is silently undone the moment
/// the unrelated deletion timer expires, erasing `disabled_at` and freeing
/// the email for a fresh signup with no `reenable` ever happening.
#[tokio::test]
async fn finalize_paths_refuse_a_disabled_account_even_past_its_grace_window() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let now = now_millis();

    let account = accounts
        .create_verified_and_attach("disabled-and-deleted@example.com", now)
        .await
        .expect("create account");
    accounts
        .disable(account.id, now, None)
        .await
        .expect("disable");
    accounts
        .soft_delete(account.id, now - GRACE_MILLIS - 1)
        .await
        .expect("soft delete past the window");

    assert!(
        !accounts
            .finalize_account(account.id)
            .await
            .expect("finalize_account must not error"),
        "finalize_account must refuse a disabled account, even past its grace window"
    );
    assert_eq!(
        accounts
            .finalize_deletions(now, GRACE_MILLIS)
            .await
            .expect("finalize_deletions must not error"),
        0,
        "finalize_deletions must sweep zero rows when the only eligible account is disabled"
    );

    let survivor = accounts
        .find_by_id(account.id)
        .await
        .expect("query")
        .expect("the disabled account survives both finalize paths");
    assert!(
        survivor.disabled_at_millis.is_some(),
        "disabled_at is untouched by the refused finalize attempts"
    );
}

#[tokio::test]
async fn finalize_deletions_erasing_reports_each_erased_rows_id() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool);
    let now = now_millis();

    let with_avatar = accounts
        .create_verified_and_attach("with-avatar@example.com", now)
        .await
        .expect("create");
    let without_avatar = accounts
        .create_verified_and_attach("without-avatar@example.com", now)
        .await
        .expect("create");
    let in_window = accounts
        .create_verified_and_attach("in-window@example.com", now)
        .await
        .expect("create");
    let path = format!("/avatars/{}.png", with_avatar.id);
    for (id, avatar_url) in [
        (with_avatar.id, Some(path)),
        (in_window.id, Some(format!("/avatars/{}.gif", in_window.id))),
    ] {
        let fields = ProfileFields {
            display_name: None,
            location: None,
            grid: None,
            avatar_url,
        };
        accounts
            .update_profile(id, &fields, now)
            .await
            .expect("set avatar");
    }
    for id in [with_avatar.id, without_avatar.id] {
        accounts
            .soft_delete(id, now - GRACE_MILLIS - 1)
            .await
            .expect("soft delete past window");
    }
    accounts
        .soft_delete(in_window.id, now - GRACE_MILLIS / 2)
        .await
        .expect("soft delete in window");

    let mut erased = accounts
        .finalize_deletions_erasing(now, GRACE_MILLIS)
        .await
        .expect("finalize sweep");
    erased.sort();

    let mut expected = vec![with_avatar.id, without_avatar.id];
    expected.sort();
    assert_eq!(erased, expected);
}

#[tokio::test]
async fn finalize_deletions_erasing_leaves_every_ineligible_row_in_place() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool);
    let now = now_millis();

    let mut ids = Vec::new();
    for email in [
        "eligible@example.com",
        "active@example.com",
        "in-window@example.com",
        "disabled@example.com",
        "disabled-past-window@example.com",
    ] {
        let account = accounts
            .create_verified_and_attach(email, now)
            .await
            .expect("create");
        ids.push(account.id);
    }
    let [eligible, active, in_window, disabled, disabled_past_window] = ids[..] else {
        unreachable!("five accounts created");
    };
    accounts
        .soft_delete(eligible, now - GRACE_MILLIS - 1)
        .await
        .expect("soft delete past window");
    accounts
        .soft_delete(in_window, now - GRACE_MILLIS / 2)
        .await
        .expect("soft delete in window");
    for id in [disabled, disabled_past_window] {
        accounts.disable(id, now, None).await.expect("disable");
    }
    accounts
        .soft_delete(disabled_past_window, now - GRACE_MILLIS - 1)
        .await
        .expect("soft delete past window");

    accounts
        .finalize_deletions_erasing(now, GRACE_MILLIS)
        .await
        .expect("finalize sweep");

    for (label, id) in [
        ("active", active),
        ("in-window", in_window),
        ("disabled", disabled),
        ("disabled past its window", disabled_past_window),
    ] {
        assert!(
            accounts.find_by_id(id).await.expect("query").is_some(),
            "the {label} row survives the sweep"
        );
    }
    // Positive control: the sweep did run and erase what it should.
    assert!(
        accounts
            .find_by_id(eligible)
            .await
            .expect("query")
            .is_none(),
        "the eligible row is erased"
    );
}

/// The sweep's cutoff agrees with `deletion_verdict`, which calls an account
/// finalizable once `now >= deleted_at + grace`: a row deleted exactly one
/// grace window ago is swept, not left for the next tick.
#[tokio::test]
async fn finalize_deletions_erasing_sweeps_a_row_exactly_one_grace_window_old() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool);
    let now = now_millis();

    let at_boundary = accounts
        .create_verified_and_attach("at-boundary@example.com", now)
        .await
        .expect("create");
    accounts
        .soft_delete(at_boundary.id, now - GRACE_MILLIS)
        .await
        .expect("soft delete exactly one window ago");
    assert_eq!(
        deletion_verdict(Some(now - GRACE_MILLIS), now, GRACE_MILLIS),
        DeletionVerdict::Finalizable,
        "the domain calls the boundary row finalizable"
    );

    accounts
        .finalize_deletions_erasing(now, GRACE_MILLIS)
        .await
        .expect("finalize sweep");

    assert!(
        accounts
            .find_by_id(at_boundary.id)
            .await
            .expect("query")
            .is_none(),
        "the boundary row is swept"
    );
}
