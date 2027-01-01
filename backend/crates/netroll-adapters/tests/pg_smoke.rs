// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Smoke test for the shared Postgres harness: proves integration tests run
//! against a REAL Postgres, not mocked SQL, and that the server a run starts
//! is the major production runs.

#[path = "support/postgres.rs"]
mod support_postgres;

use sqlx::Row;
use sqlx::postgres::PgPoolOptions;

#[tokio::test]
async fn postgres_round_trip_query() {
    let database = support_postgres::empty_database().await;

    let pool = PgPoolOptions::new()
        .connect_with(database.connect_options())
        .await
        .expect("connect to containerized postgres");

    let row = sqlx::query("SELECT 1 + 1")
        .fetch_one(&pool)
        .await
        .expect("execute round-trip query");
    let value: i32 = row.get(0);
    assert_eq!(value, 2);

    // Proven on the server, not inferred from the image the run asked for.
    let major = support_postgres::PRODUCTION_MAJOR;
    let server_version: String = sqlx::query_scalar("SHOW server_version")
        .fetch_one(&pool)
        .await
        .expect("read the server version");
    assert!(
        server_version.starts_with(&format!("{major}.")),
        "the test server reports {server_version}, not the {major}.x production runs"
    );
}
