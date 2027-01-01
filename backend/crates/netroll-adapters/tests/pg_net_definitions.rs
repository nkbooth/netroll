// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Net definitions and who owns them.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::accounts::AccountRepo;
use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::schedules::ScheduleRepo;
use netroll_domain::net::connection::NetConnectionKind;
use netroll_domain::net::enums::{Band, Mode, NetType, Visibility};
use netroll_domain::net::schedule::Schedule;
use netroll_domain::ports::nets::{AddOwnerOutcome, RemoveOwnerOutcome};
use pg_fixtures::{
    HOUR_MILLIS, migrated_pool, now_millis, sample_connections, sample_fields, seed_account,
};

#[tokio::test]
async fn create_inserts_definition_and_sole_owner_and_round_trips() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;

    let created = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-create-roundtrip",
            now_millis(),
        )
        .await
        .expect("create definition");

    assert_eq!(created.definition_version, 1);
    assert_eq!(created.owner_account_ids, vec![owner]);
    assert_eq!(created.title, "Sunday Traffic Net");
    assert_eq!(created.grid.as_deref(), Some("FN31pr"));
    assert_eq!(created.expected_duration_minutes, Some(90));
    // The connection set the create was handed is the one the definition
    // carries — a definition has no RF fact anywhere else.
    assert_eq!(
        created.connections.connections()[0].kind,
        NetConnectionKind::Hf {
            planned_frequency_hz: 14_230_000,
            band: Band::TwentyMeters,
            mode: Mode::Ssb,
        }
    );
    // Visibility defaults to Listed (sample omits it); the passed link_token
    // is stored verbatim.
    assert_eq!(created.visibility, Visibility::Listed);
    assert_eq!(created.link_token, "tok-create-roundtrip");

    let fetched = repo
        .find_by_id(created.id)
        .await
        .expect("find")
        .expect("row present");
    assert_eq!(fetched, created, "find_by_id agrees with create");
}

#[tokio::test]
async fn create_persists_unlisted_visibility_and_its_token() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;

    let mut fields = sample_fields();
    fields.visibility = Visibility::Unlisted;
    let created = repo
        .create(
            &fields,
            &sample_connections(),
            owner,
            "tok-unlisted",
            now_millis(),
        )
        .await
        .expect("create unlisted");
    assert_eq!(created.visibility, Visibility::Unlisted);
    assert_eq!(created.link_token, "tok-unlisted");

    let fetched = repo
        .find_by_id(created.id)
        .await
        .expect("find")
        .expect("row present");
    assert_eq!(fetched.visibility, Visibility::Unlisted);
    assert_eq!(fetched.link_token, "tok-unlisted");
}

#[tokio::test]
async fn find_by_link_token_resolves_any_net_and_misses_return_none() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;

    let listed = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-listed",
            now_millis(),
        )
        .await
        .expect("create listed");
    let mut unlisted_fields = sample_fields();
    unlisted_fields.visibility = Visibility::Unlisted;
    let unlisted = repo
        .create(
            &unlisted_fields,
            &sample_connections(),
            owner,
            "tok-hidden",
            now_millis(),
        )
        .await
        .expect("create unlisted");

    // The token is a permalink for ANY net regardless of visibility.
    let by_listed = repo
        .find_by_link_token("tok-listed")
        .await
        .expect("query")
        .expect("listed net present");
    assert_eq!(by_listed.id, listed.id);
    assert_eq!(by_listed.owner_account_ids, vec![owner], "owners populated");

    let by_unlisted = repo
        .find_by_link_token("tok-hidden")
        .await
        .expect("query")
        .expect("unlisted net present");
    assert_eq!(by_unlisted.id, unlisted.id);

    // A nonexistent/garbage token resolves to None.
    assert!(
        repo.find_by_link_token("no-such-token")
            .await
            .expect("query")
            .is_none()
    );
}

#[tokio::test]
async fn list_discoverable_returns_only_listed_nets() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;

    let listed = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-disc-listed",
            now_millis(),
        )
        .await
        .expect("create listed");
    let mut unlisted_fields = sample_fields();
    unlisted_fields.visibility = Visibility::Unlisted;
    repo.create(
        &unlisted_fields,
        &sample_connections(),
        owner,
        "tok-disc-hidden",
        now_millis(),
    )
    .await
    .expect("create unlisted");

    let discoverable = repo.list_discoverable().await.expect("list discoverable");
    let ids: Vec<_> = discoverable.iter().map(|d| d.id).collect();
    assert_eq!(ids, vec![listed.id], "only the Listed net is discoverable");
    assert_eq!(
        discoverable[0].owner_account_ids,
        vec![owner],
        "owners populated on discovery rows"
    );
}

#[tokio::test]
async fn list_owned_returns_only_the_accounts_active_owned_nets() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let other = seed_account(&pool, "other@example.com").await;

    let owned = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-list-owned",
            now_millis(),
        )
        .await
        .expect("create owned");
    let others_net = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            other,
            "tok-list-others",
            now_millis(),
        )
        .await
        .expect("create another account's net");
    let archived = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-list-archived",
            now_millis(),
        )
        .await
        .expect("create net to archive");
    repo.archive(archived.id, now_millis())
        .await
        .expect("archive");

    let page = repo
        .list_owned_page(owner, 50, None)
        .await
        .expect("list owned page");
    assert!(page.next.is_none(), "one row is one page");
    let mine = page.rows;
    let ids: Vec<_> = mine.iter().map(|d| d.id).collect();
    assert_eq!(
        ids,
        vec![owned.id],
        "excludes another account's net and the archived one"
    );
    assert!(!ids.contains(&others_net.id));
    assert!(!ids.contains(&archived.id));
    assert_eq!(mine[0].owner_account_ids, vec![owner], "owners populated");
}

#[tokio::test]
async fn find_by_id_missing_is_none() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool);
    assert!(
        repo.find_by_id(uuid::Uuid::now_v7())
            .await
            .expect("query")
            .is_none()
    );
}

#[tokio::test]
async fn update_increments_version_and_leaves_owners_untouched() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let created = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-stable",
            now_millis(),
        )
        .await
        .expect("create");
    assert_eq!(created.definition_version, 1);
    assert_eq!(created.visibility, Visibility::Listed);

    // Flip visibility Listed -> Unlisted on edit; the version bumps but the
    // link_token stays byte-identical (a stable permalink).
    let mut edited = sample_fields();
    edited.title = "Monday Emergency Net".to_owned();
    edited.net_type = NetType::RollCall;
    edited.visibility = Visibility::Unlisted;
    let after_first = repo
        .update(created.id, &edited, now_millis())
        .await
        .expect("first edit");
    assert_eq!(after_first.definition_version, 2, "1 -> 2");
    assert_eq!(after_first.title, "Monday Emergency Net");
    assert_eq!(after_first.net_type, NetType::RollCall);
    assert_eq!(after_first.visibility, Visibility::Unlisted);
    assert_eq!(
        after_first.link_token, created.link_token,
        "link_token is stable across edits"
    );
    assert_eq!(
        after_first.owner_account_ids,
        vec![owner],
        "owners untouched by an edit"
    );

    // Flip back to Listed; still increments and still stable token.
    let mut back = sample_fields();
    back.visibility = Visibility::Listed;
    let after_second = repo
        .update(created.id, &back, now_millis())
        .await
        .expect("second edit");
    assert_eq!(after_second.definition_version, 3, "2 -> 3");
    assert_eq!(after_second.visibility, Visibility::Listed);
    assert_eq!(after_second.link_token, created.link_token);
}

#[tokio::test]
async fn update_missing_id_is_row_not_found() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool);
    let err = repo
        .update(uuid::Uuid::now_v7(), &sample_fields(), now_millis())
        .await
        .expect_err("a zero-row UPDATE must not be silent success");
    assert!(matches!(err, sqlx::Error::RowNotFound));
}

#[tokio::test]
async fn owner_account_ids_is_empty_for_a_missing_net() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool);
    assert_eq!(
        repo.owner_account_ids(uuid::Uuid::now_v7())
            .await
            .expect("query"),
        Vec::<uuid::Uuid>::new()
    );
}

#[tokio::test]
async fn archive_sets_archived_at_and_the_row_and_its_occurrences_survive() {
    // Owner-initiated delete becomes an archive. The
    // definition row and its occurrences survive for provenance; archive is
    // idempotent (a second archive is a no-op, not an error).
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();
    let created = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-archive",
            now,
        )
        .await
        .expect("create");

    // Give it a future occurrence to prove archival never orphans history.
    let one_off = Schedule::OneOff {
        start_at_millis: now + 3 * 24 * 60 * 60 * 1000,
        timezone: chrono_tz::UTC,
    };
    schedules
        .set_schedule(created.id, &one_off, now)
        .await
        .expect("set one-off schedule");

    assert!(repo.archive(created.id, now).await.expect("archive"));

    let fetched = repo
        .find_by_id(created.id)
        .await
        .expect("query")
        .expect("the definition row survives archival");
    assert!(
        fetched.archived_at_millis.is_some(),
        "archived_at is set on the surviving row"
    );

    let occurrence_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM net_occurrences WHERE definition_id = $1")
            .bind(created.id)
            .fetch_one(&pool)
            .await
            .expect("count occurrences");
    assert_eq!(
        occurrence_rows, 1,
        "occurrences survive archival (provenance)"
    );

    // Idempotent: a second archive is a no-op (returns false), never an error.
    assert!(
        !repo.archive(created.id, now).await.expect("second archive"),
        "re-archiving an already-archived net is a no-op"
    );
}

#[tokio::test]
async fn find_by_callsign_resolves_the_holder_and_misses_are_none() {
    let (_database, pool) = migrated_pool().await;
    let accounts = AccountRepo::new(pool.clone());
    let now = now_millis();

    let holder = accounts
        .create_verified_and_attach("holder@example.com", now)
        .await
        .expect("create holder");
    accounts
        .set_callsign(holder.id, "W1AW", now)
        .await
        .expect("reserve callsign");
    // A callsign-less account exists too — it must never match.
    accounts
        .create_verified_and_attach("callsignless@example.com", now)
        .await
        .expect("create callsign-less account");

    let found = accounts
        .find_by_callsign("W1AW")
        .await
        .expect("query")
        .expect("holder resolves by callsign");
    assert_eq!(found.id, holder.id);
    assert_eq!(found.callsign.as_deref(), Some("W1AW"));

    assert!(
        accounts
            .find_by_callsign("K2XYZ")
            .await
            .expect("query")
            .is_none(),
        "a callsign no account holds resolves to None"
    );
}

#[tokio::test]
async fn add_owner_inserts_a_row_and_is_idempotent() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let creator = seed_account(&pool, "creator@example.com").await;
    let coowner = seed_account(&pool, "coowner@example.com").await;
    let created = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            creator,
            "tok-add-owner",
            now_millis(),
        )
        .await
        .expect("create");

    repo.add_owner(created.id, coowner, now_millis(), usize::MAX)
        .await
        .expect("add co-owner");
    // A duplicate add is a no-op (the composite PK) — no error, no second row.
    repo.add_owner(created.id, coowner, now_millis(), usize::MAX)
        .await
        .expect("duplicate add is idempotent");

    let owner_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM net_definition_owners WHERE net_definition_id = $1",
    )
    .bind(created.id)
    .fetch_one(&pool)
    .await
    .expect("count owners");
    assert_eq!(owner_rows, 2, "creator + co-owner, no duplicate");
}

#[tokio::test]
async fn remove_owner_reports_whether_a_row_was_removed() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let creator = seed_account(&pool, "creator@example.com").await;
    let coowner = seed_account(&pool, "coowner@example.com").await;
    let created = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            creator,
            "tok-remove-owner",
            now_millis(),
        )
        .await
        .expect("create");
    repo.add_owner(created.id, coowner, now_millis(), usize::MAX)
        .await
        .expect("add co-owner");

    assert_eq!(
        repo.remove_owner(created.id, coowner)
            .await
            .expect("remove co-owner"),
        RemoveOwnerOutcome::Removed,
        "removing a member reports Removed"
    );
    assert_eq!(
        repo.remove_owner(created.id, coowner)
            .await
            .expect("remove again"),
        RemoveOwnerOutcome::NotAMember,
        "removing a non-member reports NotAMember"
    );
    assert_eq!(
        repo.owner_account_ids(created.id).await.expect("owners"),
        vec![creator],
        "only the creator remains"
    );
}

#[tokio::test]
async fn remove_owner_refuses_the_sole_owner_atomically() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let sole = seed_account(&pool, "sole@example.com").await;
    let created = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            sole,
            "tok-sole-owner",
            now_millis(),
        )
        .await
        .expect("create");

    assert_eq!(
        repo.remove_owner(created.id, sole)
            .await
            .expect("attempt to remove the sole owner"),
        RemoveOwnerOutcome::WouldOrphan,
        "the last-owner guard runs inside remove_owner itself, not just the caller"
    );
    assert_eq!(
        repo.owner_account_ids(created.id).await.expect("owners"),
        vec![sole],
        "the sole owner is untouched — the delete never ran"
    );
}

/// Reproduces the TOCTOU race a caller-side-only guard is vulnerable to: two
/// owners of the same net are removed CONCURRENTLY. If the last-owner check
/// and the delete were two independent steps (guard in the handler, delete
/// unconditional in the adapter — the shape this test is guarding against),
/// both racers could observe the same pre-delete 2-owner snapshot, both pass
/// their independent guard, and both deletes commit — leaving the net with
/// ZERO owners, despite the rule that a net can never be voluntarily orphaned
/// through the API. `remove_owner` closes this by making the guard-check and
/// the delete a single atomic, row-locked operation: the second racer blocks
/// until the first commits, then re-observes the POST-delete owner set.
#[tokio::test]
async fn concurrent_remove_owner_calls_never_leave_the_net_ownerless() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let a = seed_account(&pool, "a@example.com").await;
    let b = seed_account(&pool, "b@example.com").await;
    let created = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            a,
            "tok-concurrent-remove",
            now_millis(),
        )
        .await
        .expect("create");
    repo.add_owner(created.id, b, now_millis(), usize::MAX)
        .await
        .expect("add second owner");

    let repo_a = repo.clone();
    let repo_b = repo.clone();
    let (result_a, result_b) = tokio::join!(
        async move { repo_a.remove_owner(created.id, a).await },
        async move { repo_b.remove_owner(created.id, b).await },
    );

    let outcomes = [
        result_a.expect("racing remove_owner must not surface a raw error"),
        result_b.expect("racing remove_owner must not surface a raw error"),
    ];
    let removed_count = outcomes
        .iter()
        .filter(|o| **o == RemoveOwnerOutcome::Removed)
        .count();
    let refused_count = outcomes
        .iter()
        .filter(|o| **o == RemoveOwnerOutcome::WouldOrphan)
        .count();
    assert_eq!(
        removed_count, 1,
        "exactly one racer removes an owner — the invariant the API guarantees"
    );
    assert_eq!(
        refused_count, 1,
        "the other racer is refused as would-be-last-owner, not silently allowed"
    );
    assert_eq!(
        repo.owner_account_ids(created.id)
            .await
            .expect("owners")
            .len(),
        1,
        "the net is left with exactly one owner — never zero"
    );
}

#[tokio::test]
async fn concurrent_add_owner_calls_never_exceed_the_cap() {
    // Mirrors `concurrent_remove_owner_calls_never_leave_the_net_ownerless`:
    // the one property the `add_owner` FOR UPDATE
    // transaction exists to guarantee — that a cap can't be exceeded by two
    // concurrent adds of DIFFERENT accounts each observing the same
    // pre-insert snapshot — was previously asserted only by a comment, never a
    // test.
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let creator = seed_account(&pool, "creator@example.com").await;
    let b = seed_account(&pool, "b@example.com").await;
    let c = seed_account(&pool, "c@example.com").await;
    let created = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            creator,
            "tok-concurrent-add",
            now_millis(),
        )
        .await
        .expect("create");

    // Cap of 2: the net already has 1 owner (the creator), so exactly ONE of
    // the two concurrent adds of DISTINCT new accounts may succeed.
    let repo_b = repo.clone();
    let repo_c = repo.clone();
    let (result_b, result_c) = tokio::join!(
        async move { repo_b.add_owner(created.id, b, now_millis(), 2).await },
        async move { repo_c.add_owner(created.id, c, now_millis(), 2).await },
    );

    let outcomes = [
        result_b.expect("racing add_owner must not surface a raw error"),
        result_c.expect("racing add_owner must not surface a raw error"),
    ];
    let added_count = outcomes
        .iter()
        .filter(|o| **o == AddOwnerOutcome::Added)
        .count();
    let at_cap_count = outcomes
        .iter()
        .filter(|o| **o == AddOwnerOutcome::AtCap)
        .count();
    assert_eq!(
        added_count, 1,
        "exactly one racer is admitted — the cap the FOR UPDATE lock exists to enforce"
    );
    assert_eq!(
        at_cap_count, 1,
        "the other racer is refused at cap, not silently admitted past it"
    );
    assert_eq!(
        repo.owner_account_ids(created.id)
            .await
            .expect("owners")
            .len(),
        2,
        "the net never exceeds its 2-owner cap despite the race"
    );
}

#[tokio::test]
async fn owner_account_ids_ordering_has_a_stable_tiebreaker_on_a_shared_instant() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let a = seed_account(&pool, "a@example.com").await;
    let b = seed_account(&pool, "b@example.com").await;
    let at = now_millis();
    // Both owners share the SAME created_at — ordering must fall back to a
    // deterministic tiebreaker (account_id), not sort arbitrarily.
    let created = repo
        .create(&sample_fields(), &sample_connections(), a, "tok-order", at)
        .await
        .expect("create");
    repo.add_owner(created.id, b, at, usize::MAX)
        .await
        .expect("add second owner at the same instant");

    let mut expected = vec![a, b];
    expected.sort();
    let first = repo.owner_account_ids(created.id).await.expect("read 1");
    let second = repo.owner_account_ids(created.id).await.expect("read 2");
    assert_eq!(first, expected, "ordered by (created_at, account_id)");
    assert_eq!(first, second, "stable across repeated reads");
}

#[tokio::test]
async fn owners_with_callsign_returns_each_owner_and_its_callsign() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let accounts = AccountRepo::new(pool.clone());
    let now = now_millis();

    let a = accounts
        .create_verified_and_attach("a@example.com", now)
        .await
        .expect("create A");
    accounts
        .set_callsign(a.id, "W1AW", now)
        .await
        .expect("A callsign");
    let b = accounts
        .create_verified_and_attach("b@example.com", now)
        .await
        .expect("create B");
    accounts
        .set_callsign(b.id, "K2XYZ", now)
        .await
        .expect("B callsign");

    let created = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            a.id,
            "tok-owners-callsign",
            now,
        )
        .await
        .expect("create");
    repo.add_owner(created.id, b.id, now, usize::MAX)
        .await
        .expect("add B");

    let owners = repo
        .owners_with_callsign(created.id)
        .await
        .expect("owners with callsign");
    let by_id: std::collections::HashMap<_, _> = owners.into_iter().collect();
    assert_eq!(by_id.get(&a.id), Some(&Some("W1AW".to_owned())));
    assert_eq!(by_id.get(&b.id), Some(&Some("K2XYZ".to_owned())));
    assert_eq!(by_id.len(), 2);
}

#[tokio::test]
async fn archive_ownerless_archives_only_zero_owner_nets_and_is_idempotent() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    let owned = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-owned",
            now,
        )
        .await
        .expect("create owned");

    // With an owner present, nothing is archived.
    assert_eq!(
        repo.archive_ownerless(now).await.expect("archive sweep"),
        0,
        "an owned net is not archived"
    );
    assert!(
        repo.find_by_id(owned.id)
            .await
            .expect("query")
            .expect("present")
            .archived_at_millis
            .is_none()
    );

    // Empty the owner set the way the account-finalize cascade does.
    sqlx::query("DELETE FROM accounts WHERE id = $1")
        .bind(owner)
        .execute(&pool)
        .await
        .expect("delete account (cascade empties owner set)");

    let archived = repo.archive_ownerless(now).await.expect("archive sweep");
    assert_eq!(archived, 1, "the now-ownerless net is archived");
    let after = repo
        .find_by_id(owned.id)
        .await
        .expect("query")
        .expect("net row survives (archived, not deleted)");
    assert_eq!(
        after.archived_at_millis,
        Some(now),
        "archived_at is set to the sweep instant"
    );

    // Idempotent: a second sweep archives nothing new and does not move the
    // already-set archived_at.
    assert_eq!(
        repo.archive_ownerless(now + HOUR_MILLIS)
            .await
            .expect("second sweep"),
        0,
        "a second sweep archives nothing"
    );
    assert_eq!(
        repo.find_by_id(owned.id)
            .await
            .expect("query")
            .expect("present")
            .archived_at_millis,
        Some(now),
        "the already-set archived_at is not moved"
    );
}

#[tokio::test]
async fn cascade_then_archive_solely_owned_archives_but_co_owned_survives() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let now = now_millis();

    // Solely-owned net: deleting the sole owner's account empties its owner
    // set; archive_ownerless then archives it.
    let sole = seed_account(&pool, "sole@example.com").await;
    let solely_owned = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            sole,
            "tok-sole",
            now,
        )
        .await
        .expect("create solely-owned");

    // Co-owned net: two owners; deleting ONE account leaves the other, so the
    // net must NOT be archived.
    let keep = seed_account(&pool, "keep@example.com").await;
    let leave = seed_account(&pool, "leave@example.com").await;
    let co_owned = repo
        .create(&sample_fields(), &sample_connections(), keep, "tok-co", now)
        .await
        .expect("create co-owned");
    repo.add_owner(co_owned.id, leave, now, usize::MAX)
        .await
        .expect("add second owner");

    sqlx::query("DELETE FROM accounts WHERE id = ANY($1)")
        .bind(vec![sole, leave])
        .execute(&pool)
        .await
        .expect("finalize both departing accounts");

    let archived = repo.archive_ownerless(now).await.expect("archive sweep");
    assert_eq!(archived, 1, "exactly the solely-owned net is archived");

    let solely = repo
        .find_by_id(solely_owned.id)
        .await
        .expect("query")
        .expect("solely-owned row survives");
    assert!(
        solely.archived_at_millis.is_some(),
        "the solely-owned net is archived"
    );

    let co = repo
        .find_by_id(co_owned.id)
        .await
        .expect("query")
        .expect("co-owned present");
    assert!(
        co.archived_at_millis.is_none(),
        "the co-owned net is NOT archived"
    );
    assert_eq!(
        co.owner_account_ids,
        vec![keep],
        "only the remaining owner is left"
    );
}

#[tokio::test]
async fn list_discoverable_excludes_archived_nets() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    let listed = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-disc-active",
            now,
        )
        .await
        .expect("create listed");
    // A second Listed net that becomes archived must drop out of discovery.
    let to_archive = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-disc-archived",
            now,
        )
        .await
        .expect("create second listed");
    sqlx::query("UPDATE net_definitions SET archived_at = now() WHERE id = $1")
        .bind(to_archive.id)
        .execute(&pool)
        .await
        .expect("archive the second net");

    let discoverable = repo.list_discoverable().await.expect("list discoverable");
    let ids: Vec<_> = discoverable.iter().map(|d| d.id).collect();
    assert_eq!(
        ids,
        vec![listed.id],
        "an archived Listed net is excluded from discovery"
    );
}

#[tokio::test]
async fn owned_active_definitions_returns_only_the_accounts_active_owned_nets() {
    // The export's "nets I own" section lists exactly
    // the account's ACTIVE owned nets — archived nets and nets owned by someone
    // else never appear. Returns (definition_id, title) pairs.
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner-export@example.com").await;
    let stranger = seed_account(&pool, "stranger-export@example.com").await;
    let now = now_millis();

    // Two active nets the account owns (distinct titles to assert on).
    let mut active_a_fields = sample_fields();
    active_a_fields.title = "Active Alpha Net".to_owned();
    let active_a = repo
        .create(
            &active_a_fields,
            &sample_connections(),
            owner,
            "tok-own-active-a",
            now,
        )
        .await
        .expect("create active a");

    let mut active_b_fields = sample_fields();
    active_b_fields.title = "Active Bravo Net".to_owned();
    let active_b = repo
        .create(
            &active_b_fields,
            &sample_connections(),
            owner,
            "tok-own-active-b",
            now,
        )
        .await
        .expect("create active b");

    // One archived net the account owns — must be excluded.
    let archived = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-own-archived",
            now,
        )
        .await
        .expect("create archived");
    assert!(repo.archive(archived.id, now).await.expect("archive"));

    // One active net owned by a DIFFERENT account — must be excluded.
    repo.create(
        &sample_fields(),
        &sample_connections(),
        stranger,
        "tok-stranger",
        now,
    )
    .await
    .expect("create stranger net");

    let mut owned = repo
        .owned_active_definitions(owner)
        .await
        .expect("owned active definitions");
    owned.sort_by(|a, b| a.1.cmp(&b.1));

    assert_eq!(
        owned,
        vec![
            (active_a.id, "Active Alpha Net".to_owned()),
            (active_b.id, "Active Bravo Net".to_owned()),
        ],
        "exactly the two active owned nets, excluding archived and stranger-owned"
    );
}
