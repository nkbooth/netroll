// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Proves the `account_consents` constraints against a real containerized
//! Postgres: one consent per (account, version), FK integrity, and a NOT NULL
//! consent timestamp.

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

async fn insert_account(pool: &PgPool, email: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO accounts (id, email) VALUES ($1, $2)")
        .bind(id)
        .bind(email)
        .execute(pool)
        .await
        .expect("seed account");
    id
}

async fn insert_consent(
    pool: &PgPool,
    account_id: Uuid,
    terms_version: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO account_consents (id, account_id, terms_version, consented_at)
         VALUES ($1, $2, $3, now())",
    )
    .bind(Uuid::now_v7())
    .bind(account_id)
    .bind(terms_version)
    .execute(pool)
    .await
    .map(|_| ())
}

#[tokio::test]
async fn one_consent_row_per_account_and_version() {
    let (_database, pool) = migrated_pool().await;
    let account_id = insert_account(&pool, "op@example.com").await;

    insert_consent(&pool, account_id, "2026-07-15")
        .await
        .expect("first consent for a version succeeds");
    let duplicate = insert_consent(&pool, account_id, "2026-07-15").await;
    assert!(
        duplicate.is_err(),
        "same (account_id, terms_version) must hit the unique constraint"
    );

    // A different version is a separate acceptance record (history is
    // preserved across bumps — that is the point of the table).
    insert_consent(&pool, account_id, "2027-01-01")
        .await
        .expect("a later terms version records separately");
}

#[tokio::test]
async fn consents_require_an_existing_account() {
    let (_database, pool) = migrated_pool().await;

    let orphan = insert_consent(&pool, Uuid::now_v7(), "2026-07-15").await;

    assert!(
        orphan.is_err(),
        "a consent row without a valid account_id must be rejected by the FK"
    );
}

#[tokio::test]
async fn consented_at_is_mandatory() {
    let (_database, pool) = migrated_pool().await;
    let account_id = insert_account(&pool, "op@example.com").await;

    let missing_timestamp = sqlx::query(
        "INSERT INTO account_consents (id, account_id, terms_version, consented_at)
         VALUES ($1, $2, $3, NULL)",
    )
    .bind(Uuid::now_v7())
    .bind(account_id)
    .bind("2026-07-15")
    .execute(&pool)
    .await;

    assert!(
        missing_timestamp.is_err(),
        "consent without a timestamp is not a recorded consent (NOT NULL)"
    );
}
