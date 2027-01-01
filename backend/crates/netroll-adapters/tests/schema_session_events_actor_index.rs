// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Proves the partial index on `session_events (actor)` exists — the one that
//! narrows the "events this account authored" scan before the Rust-side
//! filtering of the personal-data export. Asserts the physical index in the
//! catalog, never any query text.

#[path = "support/postgres.rs"]
mod support_postgres;

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

async fn migrated_pool() -> (support_postgres::TestDatabase, PgPool) {
    let database = support_postgres::migrated_database().await;

    let pool = PgPoolOptions::new()
        .connect_with(database.connect_options())
        .await
        .expect("connect to containerized postgres");

    (database, pool)
}

#[tokio::test]
async fn a_partial_index_on_session_events_actor_exists() {
    let (_database, pool) = migrated_pool().await;

    // A partial index on `actor` — its definition ends in `(actor)` and carries
    // a `WHERE (actor IS NOT NULL)` predicate. The pre-existing UNIQUE
    // constraint indexes the PAIR `(session_id, seq)`, whose definition does NOT
    // contain the substring `(actor)`, so this assertion is satisfied ONLY by
    // the dedicated actor index.
    let partial_actor_indexes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_indexes
         WHERE tablename = 'session_events'
           AND indexdef LIKE '%(actor)%'
           AND indexdef LIKE '%actor IS NOT NULL%'",
    )
    .fetch_one(&pool)
    .await
    .expect("query pg_indexes");

    assert!(
        partial_actor_indexes >= 1,
        "a partial index on session_events (actor) WHERE actor IS NOT NULL must exist for the self-check-in export query (Task 1)"
    );
}
