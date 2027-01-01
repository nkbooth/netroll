// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The one-off strip of summary recipients who are not the net's staff: rows
//! written under the initial schema come out holding only verified, active
//! owners and net-control, logger or relay grantees, and the migration's
//! predicate agrees with the repo's read.

#[path = "support/postgres.rs"]
mod support_postgres;

use std::collections::BTreeSet;

use netroll_adapters::pg::delivery_configs::DeliveryConfigRepo;
use sqlx::PgPool;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

/// The schema every deployed instance had before the strip.
const INITIAL_SCHEMA_VERSION: i64 = 20260715000000;
/// A fixed past instant, so a row the migration leaves alone is visibly
/// untouched.
const SEEDED_UPDATED_AT: &str = "2026-01-01T00:00:00Z";

fn full_set() -> Migrator {
    sqlx::migrate!("../../migrations")
}

fn initial_schema_only() -> Migrator {
    Migrator::with_migrations(
        full_set()
            .iter()
            .filter(|migration| migration.version == INITIAL_SCHEMA_VERSION)
            .cloned()
            .collect(),
    )
}

/// A database at the initial schema, and a pool on it. The handle drops the
/// database, so it is returned with the pool.
async fn initial_schema_pool() -> (support_postgres::TestDatabase, PgPool) {
    let database = support_postgres::migrated_database_from(&initial_schema_only()).await;
    let pool = PgPoolOptions::new()
        .connect_with(database.connect_options())
        .await
        .expect("connect to containerized postgres");
    (database, pool)
}

/// The states an account can be in that eligibility distinguishes.
#[derive(Clone, Copy)]
enum Standing {
    Verified,
    Unverified,
    Disabled,
    Deleting,
}

async fn insert_account(pool: &PgPool, email: &str, standing: Standing) -> Uuid {
    let id = Uuid::now_v7();
    let (verified, disabled, deleting) = match standing {
        Standing::Verified => (true, false, false),
        Standing::Unverified => (false, false, false),
        Standing::Disabled => (true, true, false),
        Standing::Deleting => (true, false, true),
    };
    sqlx::query(
        "INSERT INTO accounts (id, email, email_verified_at, disabled_at, deleted_at)
         VALUES ($1, $2,
                 CASE WHEN $3 THEN now() END,
                 CASE WHEN $4 THEN now() END,
                 CASE WHEN $5 THEN now() END)",
    )
    .bind(id)
    .bind(email)
    .bind(verified)
    .bind(disabled)
    .bind(deleting)
    .execute(pool)
    .await
    .expect("seed account");
    id
}

async fn insert_definition(pool: &PgPool, owners: &[Uuid]) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO net_definitions (id, title, net_category, net_type, link_token)
         VALUES ($1, 'Net', 'traffic', 'open', $2)",
    )
    .bind(id)
    .bind(id.to_string())
    .execute(pool)
    .await
    .expect("seed definition");
    for owner in owners {
        sqlx::query(
            "INSERT INTO net_definition_owners (net_definition_id, account_id) VALUES ($1, $2)",
        )
        .bind(id)
        .bind(owner)
        .execute(pool)
        .await
        .expect("seed owner");
    }
    id
}

/// Whether the session a grant was made on is still running.
#[derive(Clone, Copy)]
enum SessionState {
    Live,
    Closed,
}

/// A session of `definition_id` in `state`, on which `account` holds `role`,
/// spelled as the grants table stores it. Both states count: a grant outlives
/// its session.
async fn insert_grant(
    pool: &PgPool,
    definition_id: Uuid,
    account: Uuid,
    role: &str,
    state: SessionState,
) {
    let session_id = Uuid::now_v7();
    let (lifecycle, closed) = match state {
        SessionState::Live => ("live", false),
        SessionState::Closed => ("closed", true),
    };
    sqlx::query(
        "INSERT INTO net_sessions
           (id, definition_id, definition_version, definition_snapshot,
            lifecycle, started_at, closed_at, last_seq)
         VALUES ($1, $2, 1, '{\"title\":\"snap\",\"connections\":[{\"id\":\"0192f4a1-0000-7000-8000-0000000000c1\",\"position\":0,\"kind\":\"echolink\",\"node\":\"12345\"}]}'::jsonb,
                 $3, now(), CASE WHEN $4 THEN now() END, 1)",
    )
    .bind(session_id)
    .bind(definition_id)
    .bind(lifecycle)
    .bind(closed)
    .execute(pool)
    .await
    .expect("seed session");
    sqlx::query(
        "INSERT INTO net_session_roles (net_session_id, account_id, role, granted_by)
         VALUES ($1, $2, $3, NULL)",
    )
    .bind(session_id)
    .bind(account)
    .bind(role)
    .execute(pool)
    .await
    .expect("seed grant");
}

async fn insert_config(
    pool: &PgPool,
    definition_id: Uuid,
    emails: &[&str],
    webhook: Option<(&str, &str)>,
    discord: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO net_delivery_configs
           (definition_id, delivery_emails, webhook_url, webhook_secret,
            discord_webhook_url, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6::timestamptz)",
    )
    .bind(definition_id)
    .bind(
        emails
            .iter()
            .map(|e| (*e).to_owned())
            .collect::<Vec<String>>(),
    )
    .bind(webhook.map(|(url, _)| url))
    .bind(webhook.map(|(_, secret)| secret))
    .bind(discord)
    .bind(SEEDED_UPDATED_AT)
    .execute(pool)
    .await
    .expect("seed delivery config");
}

/// One config row as the migration left it.
#[derive(Debug, PartialEq, Eq)]
struct ConfigRow {
    emails: Vec<String>,
    webhook_url: Option<String>,
    webhook_secret: Option<String>,
    discord_webhook_url: Option<String>,
    updated_at_is_seeded: bool,
}

async fn config_row(pool: &PgPool, definition_id: Uuid) -> ConfigRow {
    let (emails, webhook_url, webhook_secret, discord_webhook_url, updated_at_is_seeded) =
        sqlx::query_as::<
            _,
            (
                Vec<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                bool,
            ),
        >(
            "SELECT delivery_emails, webhook_url, webhook_secret, discord_webhook_url,
                    updated_at = $2::timestamptz
               FROM net_delivery_configs WHERE definition_id = $1",
        )
        .bind(definition_id)
        .bind(SEEDED_UPDATED_AT)
        .fetch_one(pool)
        .await
        .expect("read the config row");
    ConfigRow {
        emails,
        webhook_url,
        webhook_secret,
        discord_webhook_url,
        updated_at_is_seeded,
    }
}

async fn run_the_full_set(pool: &PgPool) {
    full_set().run(pool).await.expect("migrate to the full set");
}

/// Every standing and every grantable role on one net, plus a verified owner
/// of a DIFFERENT net and an address with no account at all.
struct Seeded {
    net: Uuid,
    other_net: Uuid,
    all_emails: Vec<&'static str>,
}

async fn seed_every_standing(pool: &PgPool) -> Seeded {
    // Inserted first, listed after the owner: the kept order is the list's, and
    // it is neither alphabetical nor the order the accounts were created in.
    let zed = insert_account(pool, "zed@example.com", Standing::Verified).await;
    let owner = insert_account(pool, "owner@example.com", Standing::Verified).await;
    let logger = insert_account(pool, "logger@example.com", Standing::Verified).await;
    let live_logger = insert_account(pool, "live-logger@example.com", Standing::Verified).await;
    let unverified = insert_account(pool, "unverified@example.com", Standing::Unverified).await;
    let disabled = insert_account(pool, "disabled@example.com", Standing::Disabled).await;
    let deleting = insert_account(pool, "deleting@example.com", Standing::Deleting).await;
    let elsewhere = insert_account(pool, "elsewhere@example.com", Standing::Verified).await;
    let disabled_logger =
        insert_account(pool, "disabled-logger@example.com", Standing::Disabled).await;

    let net = insert_definition(pool, &[owner, zed, unverified, disabled, deleting]).await;
    insert_grant(pool, net, logger, "logger", SessionState::Closed).await;
    insert_grant(pool, net, live_logger, "logger", SessionState::Live).await;
    insert_grant(pool, net, disabled_logger, "logger", SessionState::Closed).await;
    // Participant is the floor every account stands on, not a staff role, and
    // an owner can still grant it by name. Verified and active, so the role is
    // the only thing that can keep this one out. Every grant below sits on its
    // own closed session: a net has at most one live session, taken above.
    let participant = insert_account(pool, "participant@example.com", Standing::Verified).await;
    insert_grant(pool, net, participant, "participant", SessionState::Closed).await;
    let net_control = insert_account(pool, "net-control@example.com", Standing::Verified).await;
    insert_grant(pool, net, net_control, "net-control", SessionState::Closed).await;
    let relay = insert_account(pool, "relay@example.com", Standing::Verified).await;
    insert_grant(pool, net, relay, "relay", SessionState::Closed).await;
    // A participant on one session who was a logger on another is staff by
    // the logger grant: the participant row must not cancel it.
    let once_logger = insert_account(pool, "once-logger@example.com", Standing::Verified).await;
    insert_grant(pool, net, once_logger, "participant", SessionState::Closed).await;
    insert_grant(pool, net, once_logger, "logger", SessionState::Closed).await;
    let other_net = insert_definition(pool, &[elsewhere]).await;

    Seeded {
        net,
        other_net,
        all_emails: vec![
            "nobody@example.com",
            "owner@example.com",
            "unverified@example.com",
            "zed@example.com",
            "disabled@example.com",
            "logger@example.com",
            "elsewhere@example.com",
            "deleting@example.com",
            "live-logger@example.com",
            "disabled-logger@example.com",
            "participant@example.com",
            "net-control@example.com",
            "once-logger@example.com",
            "relay@example.com",
        ],
    }
}

#[tokio::test]
async fn the_strip_keeps_only_verified_staff_in_the_order_they_were_listed() {
    let (_database, pool) = initial_schema_pool().await;
    let seeded = seed_every_standing(&pool).await;
    insert_config(&pool, seeded.net, &seeded.all_emails, None, None).await;

    run_the_full_set(&pool).await;

    let row = config_row(&pool, seeded.net).await;
    assert_eq!(
        row.emails,
        vec![
            "owner@example.com",
            "zed@example.com",
            "logger@example.com",
            "live-logger@example.com",
            "net-control@example.com",
            "once-logger@example.com",
            "relay@example.com",
        ],
        "owners, and holders of a net control, logger or relay grant on a closed or live \
         session, verified and active, in list order"
    );
    assert!(
        !row.updated_at_is_seeded,
        "a changed row records the change"
    );
}

#[tokio::test]
async fn an_all_outside_row_empties_its_addresses_and_keeps_every_other_column() {
    let (_database, pool) = initial_schema_pool().await;
    let seeded = seed_every_standing(&pool).await;
    // Every address on it is staff of a different net, not this one.
    insert_config(
        &pool,
        seeded.other_net,
        &["owner@example.com", "logger@example.com"],
        Some(("https://hooks.example.com/net", "secret")),
        Some("https://discord.com/api/webhooks/1/tok"),
    )
    .await;

    run_the_full_set(&pool).await;

    assert_eq!(
        config_row(&pool, seeded.other_net).await,
        ConfigRow {
            emails: Vec::new(),
            webhook_url: Some("https://hooks.example.com/net".to_owned()),
            webhook_secret: Some("secret".to_owned()),
            discord_webhook_url: Some("https://discord.com/api/webhooks/1/tok".to_owned()),
            updated_at_is_seeded: false,
        }
    );
}

#[tokio::test]
async fn rows_with_nothing_to_strip_are_not_touched() {
    let (_database, pool) = initial_schema_pool().await;
    let solo = insert_account(&pool, "solo@example.com", Standing::Verified).await;
    let clean = insert_definition(&pool, &[solo]).await;
    insert_config(&pool, clean, &["solo@example.com"], None, None).await;
    let webhook_only = insert_definition(&pool, &[solo]).await;
    insert_config(
        &pool,
        webhook_only,
        &[],
        Some(("https://hooks.example.com/w", "s2")),
        None,
    )
    .await;

    run_the_full_set(&pool).await;

    assert_eq!(
        config_row(&pool, clean).await,
        ConfigRow {
            emails: vec!["solo@example.com".to_owned()],
            webhook_url: None,
            webhook_secret: None,
            discord_webhook_url: None,
            updated_at_is_seeded: true,
        }
    );
    assert!(config_row(&pool, webhook_only).await.updated_at_is_seeded);
}

#[tokio::test]
async fn a_row_left_arming_nothing_stays_in_place() {
    // Delivery reads an empty row as off, so the strip need not delete it.
    let (_database, pool) = initial_schema_pool().await;
    let solo = insert_account(&pool, "solo@example.com", Standing::Verified).await;
    let emptied = insert_definition(&pool, &[solo]).await;
    insert_config(&pool, emptied, &["nobody@example.com"], None, None).await;

    run_the_full_set(&pool).await;

    assert_eq!(
        config_row(&pool, emptied).await.emails,
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn the_strip_keeps_exactly_the_set_the_repo_reads_as_eligible() {
    // The predicate is written twice, once in the migration and once in the
    // repo's read. Each net here lists every seeded address, so what the strip
    // keeps IS its eligible set, and the two must agree address for address.
    let (_database, pool) = initial_schema_pool().await;
    let seeded = seed_every_standing(&pool).await;
    for net in [seeded.net, seeded.other_net] {
        insert_config(&pool, net, &seeded.all_emails, None, None).await;
    }

    run_the_full_set(&pool).await;

    let repo = DeliveryConfigRepo::new(pool.clone());
    for net in [seeded.net, seeded.other_net] {
        let kept: BTreeSet<String> = config_row(&pool, net).await.emails.into_iter().collect();
        let eligible: BTreeSet<String> = repo
            .eligible_recipients(net)
            .await
            .expect("read the eligible set")
            .into_iter()
            .collect();
        assert!(
            !kept.is_empty(),
            "each net keeps someone, so agreement is not vacuous"
        );
        assert_eq!(kept, eligible);
    }
}

/// The emails the repo reads as eligible for `net`, sorted.
async fn eligible_for(pool: &PgPool, net: Uuid) -> Vec<String> {
    let mut eligible = DeliveryConfigRepo::new(pool.clone())
        .eligible_recipients(net)
        .await
        .expect("read the eligible set");
    eligible.sort();
    eligible
}

#[tokio::test]
async fn the_repo_does_not_read_a_participant_grant_as_staff() {
    // The agreement test above only says the two predicates match; this says
    // what the repo's own answer is, so they cannot agree on the wrong one.
    let (_database, pool) = initial_schema_pool().await;
    let seeded = seed_every_standing(&pool).await;
    run_the_full_set(&pool).await;

    assert_eq!(
        eligible_for(&pool, seeded.net).await,
        vec![
            "live-logger@example.com",
            "logger@example.com",
            "net-control@example.com",
            "once-logger@example.com",
            "owner@example.com",
            "relay@example.com",
            "zed@example.com",
        ]
    );
}

#[tokio::test]
async fn a_grant_naming_no_staff_role_makes_nobody_staff() {
    // The role column carries no CHECK, so it can hold a word this build does
    // not name. Staff is the three roles that are named, not "anything but
    // participant": an unknown word is kept out by both predicates.
    let (_database, pool) = initial_schema_pool().await;
    let owner = insert_account(&pool, "owner@example.com", Standing::Verified).await;
    let observer = insert_account(&pool, "observer@example.com", Standing::Verified).await;
    let net = insert_definition(&pool, &[owner]).await;
    insert_grant(&pool, net, observer, "observer", SessionState::Closed).await;
    insert_config(
        &pool,
        net,
        &["observer@example.com", "owner@example.com"],
        None,
        None,
    )
    .await;

    run_the_full_set(&pool).await;

    assert_eq!(
        config_row(&pool, net).await.emails,
        vec!["owner@example.com"]
    );
    assert_eq!(eligible_for(&pool, net).await, vec!["owner@example.com"]);
}
