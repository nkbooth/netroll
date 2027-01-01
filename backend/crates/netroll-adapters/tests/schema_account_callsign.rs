// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Schema integration tests for the `accounts.callsign` migration: run the
//! real migrations against a fresh containerized
//! Postgres and prove the partial unique index is the whole invariant —
//! many NULLs coexist, non-null duplicates collide, and freeing a value by
//! changing it away makes it reusable (no mocked SQL).

#[path = "support/postgres.rs"]
mod support_postgres;

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

/// The database is dropped with its handle, so the handle is returned with the pool.
async fn migrated_pool() -> (support_postgres::TestDatabase, PgPool) {
    let database = support_postgres::migrated_database().await;

    let pool = PgPoolOptions::new()
        .connect_with(database.connect_options())
        .await
        .expect("connect to containerized postgres");

    (database, pool)
}

async fn insert_account(
    pool: &PgPool,
    email: &str,
    callsign: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO accounts (id, email, callsign) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(email)
        .bind(callsign)
        .execute(pool)
        .await
        .map(|_| id)
}

#[tokio::test]
async fn two_accounts_cannot_share_the_same_non_null_callsign() {
    let (_database, pool) = migrated_pool().await;

    insert_account(&pool, "a@example.com", Some("W1AW"))
        .await
        .expect("first claim of a callsign succeeds");

    let collision = insert_account(&pool, "b@example.com", Some("W1AW")).await;
    assert!(
        collision.is_err(),
        "a second account claiming the same non-null callsign must violate the unique index"
    );
}

#[tokio::test]
async fn many_accounts_with_null_callsign_coexist() {
    let (_database, pool) = migrated_pool().await;

    insert_account(&pool, "a@example.com", None)
        .await
        .expect("account without a callsign succeeds");
    insert_account(&pool, "b@example.com", None)
        .await
        .expect("a second account without a callsign also succeeds — partial index excludes NULL");
    insert_account(&pool, "c@example.com", None)
        .await
        .expect("a third account without a callsign also succeeds");
}

#[tokio::test]
async fn changing_a_callsign_away_frees_it_for_another_account() {
    let (_database, pool) = migrated_pool().await;

    let account_a = insert_account(&pool, "a@example.com", Some("W1AW"))
        .await
        .expect("account A claims W1AW");

    sqlx::query("UPDATE accounts SET callsign = $2 WHERE id = $1")
        .bind(account_a)
        .bind("K1ABC")
        .execute(&pool)
        .await
        .expect("account A changes to a different callsign");

    insert_account(&pool, "b@example.com", Some("W1AW"))
        .await
        .expect("W1AW is freed once A no longer holds it, so B can claim it");
}
