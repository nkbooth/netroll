// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Proves the single-column index on `net_occurrences (scheduled_start_at)`
//! exists — the one the upcoming-discovery query orders and range-filters on.
//! Asserts the physical index in the catalog, never any query text.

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
async fn a_single_column_index_on_scheduled_start_at_exists() {
    let (_database, pool) = migrated_pool().await;

    // A single-column index on `scheduled_start_at` — its definition ends in
    // `(scheduled_start_at)`. The pre-existing UNIQUE constraint indexes the
    // PAIR `(definition_id, scheduled_start_at)`, whose definition does NOT
    // contain the substring `(scheduled_start_at)` (the leading column is
    // `definition_id`), so this assertion is satisfied ONLY by the dedicated
    // discovery ordering index.
    let single_column_indexes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_indexes
         WHERE tablename = 'net_occurrences'
           AND indexdef LIKE '%(scheduled_start_at)'",
    )
    .fetch_one(&pool)
    .await
    .expect("query pg_indexes");

    assert!(
        single_column_indexes >= 1,
        "a dedicated index on net_occurrences (scheduled_start_at) must exist for discovery ordering"
    );
}
