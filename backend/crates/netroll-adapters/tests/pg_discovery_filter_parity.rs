// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The SQL half of the discovery filter parity table: every row's net is seeded
//! and the real upcoming statement is asked the row's question. The predicate's
//! half reads the same file inside `netroll-domain`.

#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::accounts::AccountRepo;
use netroll_adapters::pg::discovery::DiscoveryRepo;
use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::schedules::ScheduleRepo;
use netroll_domain::net::discovery::{RawDiscoveryQuery, parse_discovery_query};
use netroll_domain::net::schedule::Schedule;
use netroll_domain::net::validation::{RawNetDefinition, parse_net_definition_fields};
use netroll_domain::net::wire::{NetConnectionWire, connection_set_from_wire};
use serde::Deserialize;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

const TABLE: &str =
    include_str!("../../netroll-domain/tests/fixtures/discovery_filter_parity.json");

// Far above the table's length, so no row's own net can be cut from the answer.
const LIMIT: i64 = 1_000;
const HOUR_MILLIS: u64 = 60 * 60 * 1000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Row {
    case: String,
    net: FixtureNet,
    filter: FixtureFilter,
    matches: bool,
    matched_connection_id: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FixtureNet {
    title: String,
    country: Option<String>,
    state: Option<String>,
    grid: Option<String>,
    category: String,
    #[serde(rename = "type")]
    net_type: String,
    connections: Vec<NetConnectionWire>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFilter {
    q: Option<String>,
    band: Option<String>,
    mode: Option<String>,
    kind: Option<String>,
    country: Option<String>,
    state: Option<String>,
    grid: Option<String>,
    category: Option<String>,
    #[serde(rename = "type")]
    net_type: Option<String>,
}

async fn migrated_pool() -> (support_postgres::TestDatabase, PgPool) {
    let database = support_postgres::migrated_database().await;
    let pool = PgPoolOptions::new()
        .connect_with(database.connect_options())
        .await
        .expect("connect to containerized postgres");
    (database, pool)
}

fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as u64
}

/// Seeds the row's net with one future occurrence and returns its definition id.
async fn seed_row_net(pool: &PgPool, owner: Uuid, index: usize, row: &Row, now: u64) -> Uuid {
    let net = &row.net;
    let fields = parse_net_definition_fields(RawNetDefinition {
        title: Some(net.title.clone()),
        description: None,
        country: net.country.clone(),
        state: net.state.clone(),
        grid: net.grid.clone(),
        net_category: Some(net.category.clone()),
        net_type: Some(net.net_type.clone()),
        expected_duration: None,
        visibility: None,
    })
    .unwrap_or_else(|e| panic!("{}: the net must be a valid definition: {e}", row.case));
    // The predicate's half reads the fixture's strings as they stand, so the
    // stored values must be those strings and not a canonicalized neighbour.
    assert_eq!(
        fields.title, net.title,
        "{}: title stored as written",
        row.case
    );
    assert_eq!(
        fields.country, net.country,
        "{}: country stored as written",
        row.case
    );
    assert_eq!(
        fields.state, net.state,
        "{}: state stored as written",
        row.case
    );
    assert_eq!(
        fields.grid.as_ref().map(|g| g.as_str().to_owned()),
        net.grid,
        "{}: grid stored as written",
        row.case
    );
    let connections = connection_set_from_wire(&net.connections)
        .unwrap_or_else(|_| panic!("{}: connections must read back", row.case));
    let definition = NetDefinitionRepo::new(pool.clone())
        .create(
            &fields,
            &connections,
            owner,
            &format!("tok-parity-{index}"),
            now,
        )
        .await
        .expect("create definition");
    ScheduleRepo::new(pool.clone())
        .set_schedule(
            definition.id,
            &Schedule::OneOff {
                start_at_millis: now + HOUR_MILLIS,
                timezone: chrono_tz::UTC,
            },
            now,
        )
        .await
        .expect("materialize one-off occurrence");
    definition.id
}

#[tokio::test]
async fn the_upcoming_sql_agrees_with_every_row_of_the_parity_table() {
    let rows: Vec<Row> = serde_json::from_str(TABLE).expect("the parity table parses");
    let (_database, pool) = migrated_pool().await;
    let owner = AccountRepo::new(pool.clone())
        .create_verified_and_attach("parity@example.com", now_millis())
        .await
        .expect("seed account")
        .id;
    let now = now_millis();
    let mut definition_ids = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        definition_ids.push(seed_row_net(&pool, owner, index, row, now).await);
    }

    let discovery = DiscoveryRepo::new(pool.clone());
    let mut executed = 0usize;
    let mut disagreements: Vec<String> = Vec::new();
    for (row, definition_id) in rows.iter().zip(&definition_ids) {
        let f = &row.filter;
        let query = parse_discovery_query(RawDiscoveryQuery {
            name: f.q.clone(),
            band: f.band.clone(),
            mode: f.mode.clone(),
            kind: f.kind.clone(),
            country: f.country.clone(),
            state: f.state.clone(),
            grid: f.grid.clone(),
            net_category: f.category.clone(),
            net_type: f.net_type.clone(),
            sort: None,
        })
        .unwrap_or_else(|e| panic!("{}: the endpoint would refuse this filter: {e}", row.case));
        let answer = discovery
            .list_discovery_upcoming(&query, now, LIMIT)
            .await
            .expect("list upcoming");
        assert!(!answer.truncated, "{}: the answer must be whole", row.case);
        // Only this row's own net is judged; other seeded nets matching the
        // same filter are another row's business.
        let own = answer
            .rows
            .iter()
            .find(|served| served.definition_id == *definition_id);
        let actual = (own.is_some(), own.and_then(|r| r.matched_connection_id));
        let expected = (row.matches, row.matched_connection_id);
        executed += 1;
        if actual != expected {
            disagreements.push(format!(
                "{}: expected (served, matched) {expected:?}, got {actual:?}",
                row.case
            ));
        }
    }
    assert!(executed > 0, "the parity table ran no rows");
    assert_eq!(executed, rows.len(), "every row of the table is run");
    assert!(
        disagreements.is_empty(),
        "the SQL disagrees with the table on {} row(s):\n{}",
        disagreements.len(),
        disagreements.join("\n")
    );
}
