// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The on-close delivery queue. The enqueue lives inside `NetSessionRepo::close`, so
//! these tests reach it through `close()`. The claim tests seed rows directly: they
//! are about the guarantee of one claimant, not about planning.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::delivery_configs::DeliveryConfigRepo;
use netroll_adapters::pg::delivery_jobs::DeliveryJobRepo;
use netroll_adapters::pg::net_sessions::NetSessionRepo;
use netroll_domain::net::delivery::DeliveryConfigFields;
use netroll_domain::ports::delivery::TerminalState;
use netroll_domain::ports::live::{CloseOutcome, StartOutcome};
use pg_fixtures::{HOUR_MILLIS, instant, migrated_pool, now_millis, seed_definition};
use sqlx::PgPool;

/// Starts a live session for a fresh definition and returns the repo handles
/// plus the session id — the arrange step every job test shares.
async fn seed_live_session_for_jobs(
    pool: &PgPool,
    email: &str,
) -> (
    NetSessionRepo,
    netroll_domain::net::NetDefinition,
    uuid::Uuid,
) {
    let (sessions, _log, definition) = seed_definition(pool, email).await;
    let row = match sessions
        .start(&definition, None, None, now_millis())
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    (sessions, definition, row.id)
}

fn delivery_fields(
    emails: &[&str],
    webhook: Option<&str>,
    discord: Option<&str>,
) -> DeliveryConfigFields {
    DeliveryConfigFields {
        emails: emails.iter().map(|e| (*e).to_owned()).collect(),
        webhook_url: webhook.map(str::to_owned),
        discord_webhook_url: discord.map(str::to_owned),
    }
}

/// Every leg of one session as `(destination, target, state, attempts)`, in a
/// stable order, straight off the table.
async fn legs_of(pool: &PgPool, session_id: uuid::Uuid) -> Vec<(String, String, String, i32)> {
    sqlx::query_as::<_, (String, String, String, i32)>(
        "SELECT destination, target, state, attempts FROM net_delivery_jobs
          WHERE session_id = $1 ORDER BY destination, target",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await
    .expect("read legs")
}

/// Seeds one leg row with explicit scheduling columns — the claim/prune tests'
/// fixture, bypassing the planner on purpose.
#[allow(clippy::too_many_arguments)]
async fn insert_leg(
    pool: &PgPool,
    session_id: uuid::Uuid,
    destination: &str,
    target: &str,
    state: &str,
    attempts: i32,
    next_attempt_at: u64,
    claimed_until: Option<u64>,
    completed_at: Option<u64>,
) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO net_delivery_jobs
             (id, session_id, destination, target, state, attempts, next_attempt_at,
              claimed_until, created_at, completed_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $7, $9)",
    )
    .bind(id)
    .bind(session_id)
    .bind(destination)
    .bind(target)
    .bind(state)
    .bind(attempts)
    .bind(instant(next_attempt_at))
    .bind(claimed_until.map(instant))
    .bind(completed_at.map(instant))
    .execute(pool)
    .await
    .expect("seed leg");
    id
}

const LEASE_MILLIS: u64 = 180_000;

#[tokio::test]
async fn closing_a_session_plans_one_pending_leg_per_armed_destination() {
    // The debt is recorded in the close's own transaction —
    // two addresses, a webhook and a Discord URL are four legs, each `pending`
    // with zero attempts, before any delivery task has run at all.
    let (_database, pool) = migrated_pool().await;
    let (sessions, definition, session_id) =
        seed_live_session_for_jobs(&pool, "plan@example.com").await;
    DeliveryConfigRepo::new(pool.clone())
        .set(
            definition.id,
            &delivery_fields(
                &["log@example.com", "alerts@example.org"],
                Some("https://hooks.example.com/net"),
                Some("https://discord.com/api/webhooks/1/tok"),
            ),
            Some("minted-secret"),
            now_millis(),
        )
        .await
        .expect("set config");

    let outcome = sessions
        .close(session_id, now_millis(), None)
        .await
        .expect("close");
    assert!(matches!(outcome, CloseOutcome::Closed(_)));

    let legs = legs_of(&pool, session_id).await;
    assert_eq!(
        legs,
        vec![
            ("discord".to_owned(), String::new(), "pending".to_owned(), 0),
            (
                "email".to_owned(),
                "alerts@example.org".to_owned(),
                "pending".to_owned(),
                0
            ),
            (
                "email".to_owned(),
                "log@example.com".to_owned(),
                "pending".to_owned(),
                0
            ),
            ("webhook".to_owned(), String::new(), "pending".to_owned(), 0),
        ],
        "one pending leg per armed destination, planned by the close itself"
    );
}

#[tokio::test]
async fn a_net_with_no_config_row_plans_no_legs() {
    // "Zero legs planned", first half: no config
    // row at all. (Two tests rather than one because `seed_definition` mints a
    // fixed link token, so a second definition in one database collides.)
    let (_database, pool) = migrated_pool().await;
    let (sessions, _definition, session_id) =
        seed_live_session_for_jobs(&pool, "off-a@example.com").await;
    sessions
        .close(session_id, now_millis(), None)
        .await
        .expect("close");
    assert!(
        legs_of(&pool, session_id).await.is_empty(),
        "no config row → no legs"
    );
}

#[tokio::test]
async fn a_config_row_arming_nothing_plans_no_legs() {
    // "Zero legs planned", second half: a row exists but arms no
    // destination — "delivery off" must not become "a row exists".
    let (_database, pool) = migrated_pool().await;
    let (sessions, definition, session_id) =
        seed_live_session_for_jobs(&pool, "off-b@example.com").await;
    DeliveryConfigRepo::new(pool.clone())
        .set(
            definition.id,
            &delivery_fields(&[], None, None),
            None,
            now_millis(),
        )
        .await
        .expect("set empty config");
    sessions
        .close(session_id, now_millis(), None)
        .await
        .expect("close");
    assert!(
        legs_of(&pool, session_id).await.is_empty(),
        "a config row arming nothing → no legs"
    );
}

#[tokio::test]
async fn a_losing_close_plans_no_legs() {
    // The rollback path must not plan. Close once (legs planned), wipe them,
    // close again: the second close is `NotLive` and must leave the table empty.
    let (_database, pool) = migrated_pool().await;
    let (sessions, definition, session_id) =
        seed_live_session_for_jobs(&pool, "lose@example.com").await;
    DeliveryConfigRepo::new(pool.clone())
        .set(
            definition.id,
            &delivery_fields(&["log@example.com"], None, None),
            None,
            now_millis(),
        )
        .await
        .expect("set config");
    sessions
        .close(session_id, now_millis(), None)
        .await
        .expect("first close");
    assert_eq!(legs_of(&pool, session_id).await.len(), 1);
    sqlx::query("DELETE FROM net_delivery_jobs WHERE session_id = $1")
        .bind(session_id)
        .execute(&pool)
        .await
        .expect("wipe legs");

    let second = sessions
        .close(session_id, now_millis() + 1, None)
        .await
        .expect("second close");
    assert!(matches!(second, CloseOutcome::NotLive));
    assert!(
        legs_of(&pool, session_id).await.is_empty(),
        "a NotLive close rolled back and planned nothing"
    );
    let missing = sessions
        .close(uuid::Uuid::now_v7(), now_millis(), None)
        .await
        .expect("missing close");
    assert!(matches!(missing, CloseOutcome::Missing));
}

#[tokio::test]
async fn a_state_this_build_cannot_name_is_refused_at_the_boundary() {
    // `state` was a bare `text` with the vocabulary only in a comment. Every
    // query in the repo is written against one of the four known values:
    // `due_sessions`, `claim_session`, `interrupted`, `claimed`, `mark_terminal`,
    // `reschedule` and `skip_session` all key on `state = 'pending'`, and
    // `prune_terminal` on `state <> 'pending' AND completed_at IS NOT NULL`. A
    // fifth value written by a newer deploy and then rolled back therefore
    // matches NOTHING: never claimed, never recovered, never pruned, never
    // reported — a permanent invisible delivery debt. A CHECK turns that into
    // an error where it is written instead.
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _definition, session_id) =
        seed_live_session_for_jobs(&pool, "unknown@example.com").await;
    let now = now_millis();

    let refused = sqlx::query(
        "INSERT INTO net_delivery_jobs (id, session_id, destination, target, state,
                                        attempts, next_attempt_at, created_at)
         VALUES ($1, $2, 'email', 'x@example.com', 'deferred', 0, $3, $3)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(session_id)
    .bind(instant(now))
    .execute(&pool)
    .await;
    assert!(
        refused.is_err(),
        "a state no arm matches must not be storable"
    );

    // And the four the build does name are all still storable.
    for state in ["pending", "succeeded", "failed", "skipped"] {
        sqlx::query(
            "INSERT INTO net_delivery_jobs (id, session_id, destination, target, state,
                                            attempts, next_attempt_at, created_at)
             VALUES ($1, $2, 'email', $3, $4, 0, $5, $5)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(session_id)
        .bind(format!("{state}@example.com"))
        .bind(state)
        .bind(instant(now))
        .execute(&pool)
        .await
        .unwrap_or_else(|e| panic!("{state} must remain storable: {e}"));
    }
}

#[tokio::test]
async fn a_recovery_read_is_bounded_by_its_limit() {
    // The boot pass is AWAITED before the server serves and writes one row at a
    // time, so an unbounded read after a long outage would gate the process on
    // the size of the backlog. The claim was bounded from the start; these
    // two were not.
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _definition, session_id) =
        seed_live_session_for_jobs(&pool, "bounded@example.com").await;
    let now = now_millis();
    for i in 0..5 {
        insert_leg(
            &pool,
            session_id,
            "email",
            &format!("r{i}@example.com"),
            "pending",
            1,
            now,
            Some(now + 10),
            None,
        )
        .await;
    }
    let repo = DeliveryJobRepo::new(pool.clone());
    let later = now + LEASE_MILLIS + 1;

    assert_eq!(
        repo.interrupted(later, 2).await.expect("interrupted").len(),
        2,
        "an expired-lease read stops at its limit"
    );
    assert_eq!(
        repo.claimed(3).await.expect("claimed").len(),
        3,
        "and so does the boot read"
    );
}

#[tokio::test]
async fn a_locked_leg_is_skipped_by_a_claimer_rather_than_waited_on() {
    // `FOR UPDATE SKIP LOCKED`'s actual property, which the two-claimer race
    // test cannot see: a claimer does not WAIT on a row someone else has
    // locked. Without `SKIP LOCKED` this claim blocks until the holding
    // transaction ends, which on a sweep tick means the tick stalls behind
    // whatever is holding the row.
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _definition, session_id) =
        seed_live_session_for_jobs(&pool, "locked@example.com").await;
    let now = now_millis();
    insert_leg(
        &pool, session_id, "webhook", "", "pending", 0, now, None, None,
    )
    .await;
    let repo = DeliveryJobRepo::new(pool.clone());

    let mut holder = pool.begin().await.expect("begin");
    sqlx::query("SELECT id FROM net_delivery_jobs WHERE session_id = $1 FOR UPDATE")
        .bind(session_id)
        .fetch_all(&mut *holder)
        .await
        .expect("hold the row lock");

    let claimed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        repo.claim_session(session_id, now, LEASE_MILLIS),
    )
    .await
    .expect("a claimer must SKIP a locked row, never wait on it")
    .expect("claim");
    assert!(claimed.is_empty(), "the locked row is skipped, not claimed");

    holder.rollback().await.expect("release the lock");
    assert_eq!(
        repo.claim_session(session_id, now, LEASE_MILLIS)
            .await
            .expect("claim")
            .len(),
        1,
        "and once released it claims normally"
    );
}

#[tokio::test]
async fn a_settle_from_a_spent_claim_moves_nothing_and_says_so() {
    // The claim is atomic; the SETTLE was not fenced by it. A run whose send
    // outlived its lease would move a row a NEWER claim already owned —
    // releasing a leg that is still being sent, or terminating one another
    // attempt is working on — and, because the write discarded its row count,
    // report the transition as though it had happened.
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _definition, session_id) =
        seed_live_session_for_jobs(&pool, "stale@example.com").await;
    let now = now_millis();
    insert_leg(
        &pool, session_id, "webhook", "", "pending", 0, now, None, None,
    )
    .await;
    let repo = DeliveryJobRepo::new(pool.clone());

    let first = repo
        .claim_session(session_id, now, LEASE_MILLIS)
        .await
        .expect("claim");
    assert_eq!(first.len(), 1);
    let stale = first[0].clone();

    // The lease lapses, recovery releases the leg, and a newer claim takes it.
    let later = now + LEASE_MILLIS + 1;
    assert_eq!(
        repo.reschedule(stale.id, later, stale.lease_until_millis)
            .await
            .expect("release"),
        1,
        "the release belongs to the claim that owned the leg"
    );
    let second = repo
        .claim_session(session_id, later, LEASE_MILLIS)
        .await
        .expect("second claim");
    assert_eq!(second.len(), 1);
    assert_ne!(
        second[0].lease_until_millis, stale.lease_until_millis,
        "a new claim stamps a new lease"
    );

    // The first run's send finally returns and settles against ITS claim.
    assert_eq!(
        repo.mark_terminal(
            stale.id,
            TerminalState::Succeeded,
            later,
            stale.lease_until_millis
        )
        .await
        .expect("stale settle"),
        0,
        "a settle from a spent claim moves no row"
    );
    let legs = legs_of(&pool, session_id).await;
    assert_eq!(
        legs[0].2, "pending",
        "the leg still belongs to the newer claim"
    );
}

#[tokio::test]
async fn a_due_leg_is_claimed_by_exactly_one_of_two_concurrent_claimers() {
    // Exactly one winner, and exactly one attempt burned. Note what this does
    // NOT prove: delete `SKIP LOCKED` and it still passes, because under read
    // committed the loser blocks on the row lock, re-evaluates once the winner
    // commits, sees `claimed_until IS NOT NULL` and returns nothing. The half
    // proved here is the `claimed_until IS NULL` predicate. `SKIP LOCKED`'s own
    // property is NOT BLOCKING, and it is asserted by
    // `a_locked_leg_is_skipped_by_a_claimer_rather_than_waited_on`.
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _definition, session_id) =
        seed_live_session_for_jobs(&pool, "race@example.com").await;
    let now = now_millis();
    insert_leg(
        &pool, session_id, "webhook", "", "pending", 0, now, None, None,
    )
    .await;

    let repo = DeliveryJobRepo::new(pool.clone());
    let a = {
        let repo = repo.clone();
        tokio::spawn(async move {
            repo.claim_session(session_id, now, LEASE_MILLIS)
                .await
                .expect("claim a")
        })
    };
    let b = {
        let repo = repo.clone();
        tokio::spawn(async move {
            repo.claim_session(session_id, now, LEASE_MILLIS)
                .await
                .expect("claim b")
        })
    };
    let (claimed_a, claimed_b) = (a.await.expect("join a"), b.await.expect("join b"));

    assert_eq!(
        claimed_a.len() + claimed_b.len(),
        1,
        "exactly one claimer gets the leg: {claimed_a:?} / {claimed_b:?}"
    );
    let winner = claimed_a
        .into_iter()
        .chain(claimed_b)
        .next()
        .expect("one winner");
    assert_eq!(winner.session_id, session_id);
    assert_eq!(winner.attempts, 1, "the claim burned one attempt");
    let legs = legs_of(&pool, session_id).await;
    assert_eq!(legs[0].3, 1, "and the row agrees");
    // A third claim right after finds nothing: the lease is live.
    assert!(
        repo.claim_session(session_id, now, LEASE_MILLIS)
            .await
            .expect("claim c")
            .is_empty()
    );
}

#[tokio::test]
async fn an_unclaimable_leg_is_invisible_to_a_claim_and_an_expired_lease_is_interrupted() {
    // Four legs a claim must NOT return: not yet due, leased and unexpired,
    // already terminal, and leased-but-EXPIRED. The last one is the deliberate
    // asymmetry — an expired lease is surfaced by `interrupted`, never
    // re-claimed blindly, because whether it may be retried is per destination.
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _definition, session_id) =
        seed_live_session_for_jobs(&pool, "invis@example.com").await;
    let now = now_millis();
    insert_leg(
        &pool,
        session_id,
        "email",
        "later@example.com",
        "pending",
        0,
        now + 60_000,
        None,
        None,
    )
    .await;
    insert_leg(
        &pool,
        session_id,
        "webhook",
        "",
        "pending",
        1,
        now,
        Some(now + LEASE_MILLIS),
        None,
    )
    .await;
    insert_leg(
        &pool,
        session_id,
        "email",
        "done@example.com",
        "succeeded",
        1,
        now,
        None,
        Some(now),
    )
    .await;
    let expired = insert_leg(
        &pool,
        session_id,
        "discord",
        "",
        "pending",
        1,
        now,
        Some(now - 1),
        None,
    )
    .await;

    let repo = DeliveryJobRepo::new(pool.clone());
    assert!(
        repo.claim_session(session_id, now, LEASE_MILLIS)
            .await
            .expect("claim")
            .is_empty(),
        "none of the four is claimable"
    );
    let interrupted = repo.interrupted(now, 256).await.expect("interrupted");
    assert_eq!(interrupted.len(), 1);
    assert_eq!(interrupted[0].id, expired);
    assert_eq!(interrupted[0].destination, "discord");
}

#[tokio::test]
async fn prune_terminal_is_idempotent_and_never_touches_a_pending_row() {
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _definition, session_id) =
        seed_live_session_for_jobs(&pool, "prune@example.com").await;
    let now = now_millis();
    let retention = 30 * 24 * HOUR_MILLIS;
    // Terminal and past the window; terminal and inside it; pending and ancient.
    insert_leg(
        &pool,
        session_id,
        "email",
        "old@example.com",
        "failed",
        10,
        now - retention - 2 * HOUR_MILLIS,
        None,
        Some(now - retention - HOUR_MILLIS),
    )
    .await;
    insert_leg(
        &pool,
        session_id,
        "email",
        "new@example.com",
        "succeeded",
        1,
        now,
        None,
        Some(now - HOUR_MILLIS),
    )
    .await;
    insert_leg(
        &pool,
        session_id,
        "webhook",
        "",
        "pending",
        0,
        now - retention - HOUR_MILLIS,
        None,
        None,
    )
    .await;

    let repo = DeliveryJobRepo::new(pool.clone());
    assert_eq!(repo.prune_terminal(now, retention).await.expect("prune"), 1);
    assert_eq!(
        repo.prune_terminal(now, retention)
            .await
            .expect("prune again"),
        0,
        "idempotent"
    );
    let remaining = legs_of(&pool, session_id).await;
    assert_eq!(remaining.len(), 2);
    assert!(
        remaining
            .iter()
            .any(|(d, _, state, _)| d == "webhook" && state == "pending"),
        "a pending debt is never pruned, however old"
    );
}

#[tokio::test]
async fn skip_session_moves_every_pending_leg_and_leaves_terminal_ones_alone() {
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _definition, session_id) =
        seed_live_session_for_jobs(&pool, "skip@example.com").await;
    let now = now_millis();
    insert_leg(
        &pool,
        session_id,
        "email",
        "a@example.com",
        "pending",
        1,
        now,
        Some(now + LEASE_MILLIS),
        None,
    )
    .await;
    insert_leg(
        &pool, session_id, "webhook", "", "pending", 0, now, None, None,
    )
    .await;
    insert_leg(
        &pool,
        session_id,
        "discord",
        "",
        "succeeded",
        1,
        now,
        None,
        Some(now),
    )
    .await;

    let repo = DeliveryJobRepo::new(pool.clone());
    assert_eq!(repo.skip_session(session_id, now).await.expect("skip"), 2);
    let legs = legs_of(&pool, session_id).await;
    assert_eq!(legs.iter().filter(|(_, _, s, _)| s == "skipped").count(), 2);
    assert_eq!(
        legs.iter().filter(|(_, _, s, _)| s == "succeeded").count(),
        1
    );
    // And a terminal row cannot be re-terminated with a different verdict.
    let succeeded = sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT id FROM net_delivery_jobs WHERE session_id = $1 AND state = 'succeeded'",
    )
    .bind(session_id)
    .fetch_one(&pool)
    .await
    .expect("succeeded id");
    // Any lease value: the `state = 'pending'` half of the guard already refuses
    // a terminal row, and this asserts that half specifically.
    assert_eq!(
        repo.mark_terminal(succeeded, TerminalState::Failed, now, now)
            .await
            .expect("mark"),
        0,
        "a terminal row is not re-terminated, and the write says so"
    );
    assert_eq!(
        legs_of(&pool, session_id)
            .await
            .iter()
            .filter(|(_, _, s, _)| s == "succeeded")
            .count(),
        1
    );
}
