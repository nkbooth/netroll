// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Favorites, and the paged reads of favorite and owned nets.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::favorites::FavoritesRepo;
use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_domain::net::connection::NetConnectionKind;
use netroll_domain::net::enums::{Band, Mode, NetCategory, NetType, Visibility};
use pg_fixtures::{migrated_pool, now_millis, sample_connections, sample_fields, seed_account};
use sqlx::PgPool;

/// Creates a net owned by `owner` and returns its id, letting a test vary
/// visibility without repeating the `create` boilerplate.
async fn seed_net(
    defs: &NetDefinitionRepo,
    owner: uuid::Uuid,
    link_token: &str,
    visibility: Visibility,
) -> uuid::Uuid {
    let mut fields = sample_fields();
    fields.visibility = visibility;
    defs.create(
        &fields,
        &sample_connections(),
        owner,
        link_token,
        now_millis(),
    )
    .await
    .expect("create net")
    .id
}

async fn favorite_row_count(pool: &PgPool, account_id: uuid::Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM net_favorites WHERE account_id = $1")
        .bind(account_id)
        .fetch_one(pool)
        .await
        .expect("count favorites")
}

#[tokio::test]
async fn add_favorite_is_idempotent_no_duplicate_row_no_error() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let favorites = FavoritesRepo::new(pool.clone());
    let account = seed_account(&pool, "fav@example.com").await;
    let net = seed_net(&defs, account, "tok-idem", Visibility::Listed).await;

    favorites
        .add(account, net, now_millis())
        .await
        .expect("first favorite");
    favorites
        .add(account, net, now_millis())
        .await
        .expect("re-favoriting is a no-op success, never a duplicate or error");

    assert_eq!(
        favorite_row_count(&pool, account).await,
        1,
        "favoriting twice leaves exactly one row (composite PK idempotency)"
    );
}

#[tokio::test]
async fn remove_favorite_is_idempotent_absent_is_success() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let favorites = FavoritesRepo::new(pool.clone());
    let account = seed_account(&pool, "fav@example.com").await;
    let net = seed_net(&defs, account, "tok-rm", Visibility::Listed).await;

    // Removing a favorite that was never added is a success no-op, not an error.
    favorites
        .remove(account, net)
        .await
        .expect("removing an absent favorite is a no-op success");
    assert_eq!(favorite_row_count(&pool, account).await, 0);

    favorites
        .add(account, net, now_millis())
        .await
        .expect("favorite");
    assert_eq!(favorite_row_count(&pool, account).await, 1);
    favorites.remove(account, net).await.expect("unfavorite");
    assert_eq!(
        favorite_row_count(&pool, account).await,
        0,
        "unfavorite deletes the row"
    );
    // A second remove is still a success no-op.
    favorites
        .remove(account, net)
        .await
        .expect("second remove is idempotent");
}

#[tokio::test]
async fn list_for_account_is_scoped_ordered_and_includes_unlisted_and_archived() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let favorites = FavoritesRepo::new(pool.clone());
    let now = now_millis();

    let alice = seed_account(&pool, "alice@example.com").await;
    let bob = seed_account(&pool, "bob@example.com").await;

    // Alice favorites three nets: a Listed one, an Unlisted one, and one that
    // is later archived. My Nets is a PRIVATE view — unlike public discovery it
    // must surface Unlisted AND archived favorites.
    let listed = seed_net(&defs, alice, "tok-listed", Visibility::Listed).await;
    let unlisted = seed_net(&defs, alice, "tok-unlisted", Visibility::Unlisted).await;
    let archived = seed_net(&defs, alice, "tok-archived", Visibility::Listed).await;
    defs.archive(archived, now).await.expect("archive the net");

    // Bob favorites his own net — it must never appear in Alice's list.
    let bobs_net = seed_net(&defs, bob, "tok-bob", Visibility::Listed).await;

    favorites.add(alice, listed, now).await.expect("fav listed");
    favorites
        .add(alice, unlisted, now)
        .await
        .expect("fav unlisted");
    favorites
        .add(alice, archived, now)
        .await
        .expect("fav archived");
    favorites
        .add(bob, bobs_net, now)
        .await
        .expect("bob favs his own");

    // Pin created_at to distinct instants so the created_at-DESC order is
    // deterministic (newest favorite first) rather than wall-clock-dependent.
    for (net, at) in [
        (listed, now),
        (unlisted, now + 1000),
        (archived, now + 2000),
    ] {
        sqlx::query(
            "UPDATE net_favorites SET created_at = to_timestamp($3::double precision / 1000)
             WHERE account_id = $1 AND net_definition_id = $2",
        )
        .bind(alice)
        .bind(net)
        .bind(at as i64)
        .execute(&pool)
        .await
        .expect("pin created_at");
    }

    let rows = favorites
        .list_for_account(alice)
        .await
        .expect("list Alice's favorites");

    // Account-scoped: exactly Alice's three, Bob's excluded.
    assert_eq!(rows.len(), 3, "only Alice's three favorites");
    let ids: Vec<uuid::Uuid> = rows.iter().map(|r| r.id).collect();
    assert!(
        !ids.contains(&bobs_net),
        "Bob's favorite is not in Alice's list"
    );

    // Deterministic newest-first order by favorited_at (created_at DESC).
    assert_eq!(
        ids,
        vec![archived, unlisted, listed],
        "favorites are ordered newest-favorited first"
    );

    // The Unlisted favorite is present with its link token (return-link).
    let unlisted_row = rows
        .iter()
        .find(|r| r.id == unlisted)
        .expect("unlisted present");
    assert_eq!(unlisted_row.link_token, "tok-unlisted");
    assert!(
        unlisted_row.archived_at_millis.is_none(),
        "the unlisted net is not archived"
    );

    // The archived favorite is present WITH its archival instant (indicator),
    // never silently dropped.
    let archived_row = rows
        .iter()
        .find(|r| r.id == archived)
        .expect("archived present");
    assert_eq!(archived_row.archived_at_millis, Some(now));

    // Bob's own list contains only his net.
    let bob_rows = favorites.list_for_account(bob).await.expect("list Bob");
    assert_eq!(bob_rows.len(), 1);
    assert_eq!(bob_rows[0].id, bobs_net);
}

#[tokio::test]
async fn list_for_account_carries_display_fields_from_the_definition() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let favorites = FavoritesRepo::new(pool.clone());
    let account = seed_account(&pool, "fav@example.com").await;
    let net = seed_net(&defs, account, "tok-fields", Visibility::Listed).await;
    favorites
        .add(account, net, now_millis())
        .await
        .expect("favorite");

    let rows = favorites.list_for_account(account).await.expect("list");
    let row = rows.first().expect("one favorite");
    assert_eq!(row.id, net);
    assert_eq!(row.title, "Sunday Traffic Net");
    assert_eq!(
        row.connections.connections()[0].kind,
        NetConnectionKind::Hf {
            planned_frequency_hz: 14_230_000,
            band: Band::TwentyMeters,
            mode: Mode::Ssb,
        },
        "the favorites read carries the net's ways in"
    );
    assert_eq!(row.net_category, NetCategory::Traffic);
    assert_eq!(row.net_type, NetType::Open);
    assert_eq!(row.grid.as_deref(), Some("FN31pr"));
    assert_eq!(row.expected_duration_minutes, Some(90));
    assert_eq!(row.link_token, "tok-fields");
}

#[tokio::test]
async fn favorites_page_walks_every_row_exactly_once_newest_first() {
    // The keyset walk is total. Five favorites, TWO of
    // which share a favorited_at millisecond — seeded through `add(…, now_millis)`
    // so the shared instant is a fixture fact — and built so that shared pair
    // straddles the limit=2 page edge, asserted directly rather than assumed. A
    // `created_at`-only cursor skips or repeats a row there; the row-value
    // `(created_at, net_definition_id)` cursor does not.
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let favorites = FavoritesRepo::new(pool.clone());
    let account = seed_account(&pool, "fav-walker@example.com").await;
    let owner = seed_account(&pool, "owner@example.com").await;

    let base = now_millis();
    let mut seeded: Vec<(u64, uuid::Uuid)> = Vec::new();
    for (i, offset) in [1_000_u64, 2_000, 3_000, 3_000, 4_000].iter().enumerate() {
        let net = seed_net(&defs, owner, &format!("tok-fw-{i}"), Visibility::Listed).await;
        favorites
            .add(account, net, base + offset)
            .await
            .expect("seed favorite");
        seeded.push((base + offset, net));
    }

    let first = favorites
        .list_for_account_page(account, 2, None)
        .await
        .expect("page 1");
    assert_eq!(first.rows.len(), 2);
    let resume = first.next.expect("a second page exists");
    let second = favorites
        .list_for_account_page(account, 2, Some(resume))
        .await
        .expect("page 2");
    assert_eq!(second.rows.len(), 2);
    // THE FIXTURE'S OWN PRECONDITION: the tie really does straddle this edge.
    assert_eq!(
        first.rows[1].favorited_at_millis, second.rows[0].favorited_at_millis,
        "page 1's last row and page 2's first row must share a favorited_at, \
         or this test proves nothing about a shared-timestamp boundary"
    );

    let mut walked: Vec<(u64, uuid::Uuid)> = Vec::new();
    let mut cursor = None;
    for _ in 0..10 {
        let page = favorites
            .list_for_account_page(account, 2, cursor)
            .await
            .expect("walk page");
        walked.extend(page.rows.iter().map(|r| (r.favorited_at_millis, r.id)));
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(walked.len(), 5, "no duplicates and no gaps: {walked:?}");
    let mut expected = seeded.clone();
    expected.sort_by(|a, b| b.cmp(a));
    assert_eq!(
        walked, expected,
        "exactly the seeded rows, strictly newest-first by (favorited_at, id)"
    );
}

#[tokio::test]
async fn owned_page_walks_every_row_exactly_once_newest_first() {
    // The same walk over the owned-nets read, which
    // orders by (created_at DESC, id DESC) — `create` takes the clock, so the
    // shared instant is pinned through the repo rather than by UPDATE. The
    // archived net and another account's net stay out, as the read it replaces
    // promised.
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner-walker@example.com").await;
    let other = seed_account(&pool, "other@example.com").await;

    let base = now_millis();
    let mut seeded: Vec<(u64, uuid::Uuid)> = Vec::new();
    for (i, offset) in [1_000_u64, 2_000, 3_000, 3_000, 4_000].iter().enumerate() {
        let net = repo
            .create(
                &sample_fields(),
                &sample_connections(),
                owner,
                &format!("tok-ow-{i}"),
                base + offset,
            )
            .await
            .expect("create owned");
        seeded.push((base + offset, net.id));
    }
    repo.create(
        &sample_fields(),
        &sample_connections(),
        other,
        "tok-ow-other",
        base + 5_000,
    )
    .await
    .expect("another account's net");
    let archived = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-ow-archived",
            base + 6_000,
        )
        .await
        .expect("net to archive");
    repo.archive(archived.id, base + 7_000)
        .await
        .expect("archive");

    let first = repo.list_owned_page(owner, 2, None).await.expect("page 1");
    assert_eq!(first.rows.len(), 2);
    let resume = first.next.expect("a second page exists");
    let second = repo
        .list_owned_page(owner, 2, Some(resume))
        .await
        .expect("page 2");
    assert_eq!(second.rows.len(), 2);
    assert_eq!(
        first.rows[1].created_at_millis, second.rows[0].created_at_millis,
        "page 1's last row and page 2's first row must share a created_at, \
         or this test proves nothing about a shared-timestamp boundary"
    );

    let mut walked: Vec<(u64, uuid::Uuid)> = Vec::new();
    let mut cursor = None;
    for _ in 0..10 {
        let page = repo
            .list_owned_page(owner, 2, cursor)
            .await
            .expect("walk page");
        assert!(
            page.rows.iter().all(|d| d.owner_account_ids == vec![owner]),
            "owners populated on every paged row"
        );
        walked.extend(page.rows.iter().map(|d| (d.created_at_millis, d.id)));
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(walked.len(), 5, "no duplicates and no gaps: {walked:?}");
    let mut expected = seeded.clone();
    expected.sort_by(|a, b| b.cmp(a));
    assert_eq!(
        walked, expected,
        "exactly the owner's active nets, strictly newest-first by (created_at, id)"
    );
}

#[tokio::test]
async fn two_favorites_written_in_one_millisecond_order_the_same_through_both_reads() {
    // `add` is clock-written at millisecond precision, so two favorites
    // sharing a `created_at` is routine (two rapid
    // PUTs, every fixed-clock test) and the tiebreak decides their order. The
    // personal-data export (`list_for_account`) and the My Nets page
    // (`list_for_account_page`) are two views of ONE collection and must not
    // disagree about which of the pair came first: both are `(created_at DESC,
    // net_definition_id DESC)`, pinned here through both reads, not one.
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let favorites = FavoritesRepo::new(pool.clone());
    let account = seed_account(&pool, "tied@example.com").await;
    let owner = seed_account(&pool, "owner@example.com").await;
    let shared_instant = now_millis();

    let first = seed_net(&defs, owner, "tok-tie-1", Visibility::Listed).await;
    let second = seed_net(&defs, owner, "tok-tie-2", Visibility::Listed).await;
    favorites
        .add(account, first, shared_instant)
        .await
        .expect("favorite one");
    favorites
        .add(account, second, shared_instant)
        .await
        .expect("favorite two");

    let unpaged: Vec<uuid::Uuid> = favorites
        .list_for_account(account)
        .await
        .expect("export read")
        .iter()
        .map(|r| r.id)
        .collect();
    let paged: Vec<uuid::Uuid> = favorites
        .list_for_account_page(account, 10, None)
        .await
        .expect("page read")
        .rows
        .iter()
        .map(|r| r.id)
        .collect();

    // THE FIXTURE'S OWN PRECONDITION: the pair really does tie on created_at.
    assert_eq!(unpaged.len(), 2, "both favorites: {unpaged:?}");
    let mut expected = vec![first, second];
    expected.sort_by(|a, b| b.cmp(a));
    assert_eq!(
        paged, expected,
        "the page read breaks the tie on net_definition_id DESC"
    );
    assert_eq!(
        unpaged, paged,
        "the export and the page disagree about which same-millisecond favorite came first"
    );
}
