// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The arrange steps the `pg_*` repo tests share. Included by `#[path]` beside
//! `postgres.rs`, which it takes its database from.
#![allow(
    dead_code,
    reason = "included into several test binaries, and each uses a subset"
)]

use netroll_adapters::pg::accounts::AccountRepo;
use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::net_sessions::NetSessionRepo;
use netroll_adapters::pg::session_events::SessionEventLog;
use netroll_domain::callsign::parse_callsign;
use netroll_domain::check_in::{CheckInSource, StayingStatus};
use netroll_domain::model::account::ProfileFields;
use netroll_domain::net::connection::{NetConnection, NetConnectionKind, NetConnectionSet};
use netroll_domain::net::enums::{Band, Mode};
use netroll_domain::net::validation::{RawNetDefinition, parse_net_definition_fields};
use netroll_domain::ports::live::{EditCheckInOutcome, NewCheckIn, StartOutcome};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

use crate::support_postgres::{TestDatabase, migrated_database};

/// One hour in milliseconds.
pub const HOUR_MILLIS: u64 = 60 * 60 * 1000;

/// A migrated database and a pool on it. The database is dropped with its
/// handle, so the handle is returned with the pool.
pub async fn migrated_pool() -> (TestDatabase, PgPool) {
    let database = migrated_database().await;

    let pool = PgPoolOptions::new()
        // The default (10) already lets same-row concurrent appends race at
        // the Postgres row-lock level (any 2+ simultaneously-held connections
        // suffice to prove the lock serializes them). Raised so a 50-way
        // concurrency test can have every task in flight against
        // Postgres at once, rather than the default 10 at a time — a
        // stronger, unambiguous exercise of the same guarantee.
        .max_connections(50)
        .connect_with(database.connect_options())
        .await
        .expect("connect to containerized postgres");

    (database, pool)
}

/// The wall clock in epoch milliseconds.
pub fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as u64
}

/// A fully-populated profile write shape for the `update_profile` tests.
pub fn full_profile() -> ProfileFields {
    ProfileFields {
        display_name: Some("Maria".to_owned()),
        location: Some("Hartford, CT".to_owned()),
        grid: Some("FN31pr".to_owned()),
        avatar_url: Some("https://example.com/me.png".to_owned()),
    }
}

/// Seeds a verified account and returns its id (owner FK needs a real row).
pub async fn seed_account(pool: &PgPool, email: &str) -> uuid::Uuid {
    AccountRepo::new(pool.clone())
        .create_verified_and_attach(email, now_millis())
        .await
        .expect("seed account")
        .id
}

/// The connection a fixture net is born with unless its test names another: a
/// definition carries no connection fact of its own, so `create` takes the set
/// as an argument.
pub fn sample_connections() -> NetConnectionSet {
    rf_connections(Band::TwentyMeters, Mode::Ssb)
}

/// One HF way on `band`/`mode` — what a discovery filter test seeds a net with,
/// since band and mode are a connection's facts and discovery matches on the
/// connection set.
pub fn rf_connections(band: Band, mode: Mode) -> NetConnectionSet {
    NetConnectionSet::new(vec![NetConnection {
        id: uuid::Uuid::now_v7(),
        position: 0,
        kind: NetConnectionKind::Hf {
            planned_frequency_hz: 14_230_000,
            band,
            mode,
        },
    }])
    .expect("one connection is a valid set")
}

/// One EchoLink way in and nothing else — a net with no band and no mode,
/// the internet-only sibling of `rf_connections`.
pub fn echolink_connections() -> NetConnectionSet {
    NetConnectionSet::new(vec![NetConnection {
        id: uuid::Uuid::now_v7(),
        position: 0,
        kind: NetConnectionKind::EchoLink {
            node: "12345".to_owned(),
        },
    }])
    .expect("one connection is a valid set")
}

/// A validated write shape for the repo tests, with every field but visibility set.
pub fn sample_fields() -> netroll_domain::net::validation::NetDefinitionFields {
    parse_net_definition_fields(RawNetDefinition {
        title: Some("Sunday Traffic Net".to_owned()),
        description: Some("Weekly NTS".to_owned()),
        country: Some("USA".to_owned()),
        state: Some("CT".to_owned()),
        grid: Some("fn31pr".to_owned()),
        net_category: Some("traffic".to_owned()),
        net_type: Some("open".to_owned()),
        expected_duration: Some("90".to_owned()),
        visibility: None,
    })
    .expect("valid sample fields")
}

/// One day in milliseconds.
pub const DAY_MILLIS: u64 = 24 * 60 * 60 * 1000;

/// Creates a definition and returns the session repo, the event log, and the
/// definition — the arrange step for the atomic start/close tests.
pub async fn seed_definition(
    pool: &PgPool,
    email: &str,
) -> (
    NetSessionRepo,
    SessionEventLog,
    netroll_domain::net::NetDefinition,
) {
    let defs = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(pool, email).await;
    let definition = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            // Per email, so one database can hold several seeded definitions.
            &format!("tok-{email}"),
            now_millis(),
        )
        .await
        .expect("create definition");
    (
        NetSessionRepo::new(pool.clone()),
        SessionEventLog::new(pool.clone()),
        definition,
    )
}

/// Seeds a live session with one staff check-in per entry of `calls`, returning
/// the repo, the log, the session id, the acting account and the check-in ids in
/// insertion order.
pub async fn seed_live_roster(
    pool: &PgPool,
    email: &str,
    calls: &[&str],
) -> (
    NetSessionRepo,
    SessionEventLog,
    uuid::Uuid,
    uuid::Uuid,
    Vec<uuid::Uuid>,
) {
    let (sessions, log, definition) = seed_definition(pool, email).await;
    let started_at = now_millis();
    let actor = seed_account(pool, &format!("actor-{email}")).await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let mut ids = Vec::new();
    for (i, call) in calls.iter().enumerate() {
        let id = uuid::Uuid::now_v7();
        ids.push(id);
        sessions
            .add_check_in(NewCheckIn {
                session_id: row.id,
                callsign: &parse_callsign(call).expect("valid"),
                check_in_id: id,
                client_event_id: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                name: None,
                location: None,
                grid: None,
                source: CheckInSource::Staff,
                via: None,
                relayed_by: None,
                added_by_callsign: None,
                actor_id: Some(actor),
                at_millis: started_at + 1_000 + i as u64,
            })
            .await
            .expect("add");
    }
    (sessions, log, row.id, actor, ids)
}

/// The check-in ids in the order the folded log gives the roster.
pub async fn folded_order(log: &SessionEventLog, session_id: uuid::Uuid) -> Vec<uuid::Uuid> {
    let events = log.events_since(session_id, 0).await.expect("read the log");
    netroll_domain::fold::replay(&events, 0)
        .roster
        .iter()
        .map(|entry| entry.check_in_id)
        .collect()
}

/// The kind of every event in the session's log, in order.
pub async fn event_kinds(log: &SessionEventLog, session_id: uuid::Uuid) -> Vec<&'static str> {
    log.events_since(session_id, 0)
        .await
        .expect("read the log")
        .iter()
        .map(|event| event.body.kind())
        .collect()
}

/// Seeds a definition (owned by a fresh account) + a live session, plus a
/// separate staff account to grant roles to. Returns `(session_id,
/// staff_account_id)`.
pub async fn seed_role_fixture(pool: &PgPool, suffix: &str) -> (uuid::Uuid, uuid::Uuid) {
    let defs = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(pool, &format!("role-owner-{suffix}@example.com")).await;
    let definition = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            &format!("tok-{suffix}"),
            now_millis(),
        )
        .await
        .expect("create definition");
    let sessions = NetSessionRepo::new(pool.clone());
    let session = sessions
        .create(&definition, now_millis())
        .await
        .expect("create session");
    let staff = seed_account(pool, &format!("role-staff-{suffix}@example.com")).await;
    (session.id, staff)
}

/// Starts a live session and returns (repo, log, session id): the arrange step
/// for the control-status tests. Its definition's link token is keyed off
/// `email`, so one test can start two independent sessions.
pub async fn start_live_session(
    pool: &PgPool,
    email: &str,
    actor: uuid::Uuid,
) -> (NetSessionRepo, SessionEventLog, uuid::Uuid) {
    let defs = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(pool, email).await;
    let token = format!("tok-{email}");
    let definition = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            &token,
            now_millis(),
        )
        .await
        .expect("create definition");
    let sessions = NetSessionRepo::new(pool.clone());
    let log = SessionEventLog::new(pool.clone());
    let row = match sessions
        .start(&definition, Some(actor), None, now_millis())
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    (sessions, log, row.id)
}

/// Starts a live session on a fresh net definition owned by `owner`.
pub async fn seed_live_session(
    pool: &PgPool,
    owner: uuid::Uuid,
    token: &str,
) -> netroll_domain::ports::live::NetSessionRow {
    let defs = NetDefinitionRepo::new(pool.clone());
    let sessions = NetSessionRepo::new(pool.clone());
    let def = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            token,
            now_millis(),
        )
        .await
        .expect("create def");
    match sessions
        .start(&def, Some(owner), None, now_millis())
        .await
        .expect("start session")
    {
        StartOutcome::Started(row) => *row,
        other => panic!("expected Started, got {other:?}"),
    }
}

/// Checks `account` out of the check-in it holds, as a participant would before
/// checking in again.
pub async fn check_out_at(
    pool: &PgPool,
    session: uuid::Uuid,
    account: uuid::Uuid,
    check_in_id: uuid::Uuid,
    at_millis: u64,
) {
    let outcome = NetSessionRepo::new(pool.clone())
        .remove_check_in(session, check_in_id, 1, Some(account), at_millis)
        .await
        .expect("self checkout");
    assert!(matches!(outcome, EditCheckInOutcome::Applied(_)));
}

/// `millis` as the timestamp a query binds.
pub fn instant(millis: u64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(millis as i64).expect("test instant in chrono range")
}
