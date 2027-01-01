// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Fixture staff for the delivery suites: only a net's staff may receive its
//! summary, and those suites test the config and the delivery, not how staff
//! is made, so a direct insert does it.

use serde_json::Value;
use sqlx::PgPool;

/// Makes each address the verified email of a co-owner of `definition_id`, so
/// a test may save it as a summary recipient.
pub async fn make_staff(pool: &PgPool, definition_id: &str, emails: &[&str]) {
    for email in emails {
        sqlx::query(
            "WITH account AS (
                 INSERT INTO accounts (id, email, email_verified_at)
                 VALUES (gen_random_uuid(), $1, now())
                 ON CONFLICT (email) DO UPDATE SET email = excluded.email
                 RETURNING id
             )
             INSERT INTO net_definition_owners (net_definition_id, account_id)
             SELECT $2::uuid, id FROM account
             ON CONFLICT DO NOTHING",
        )
        .bind(email.trim().to_ascii_lowercase())
        .bind(definition_id)
        .execute(pool)
        .await
        .expect("make a fixture recipient staff");
    }
}

/// [`make_staff`] for every address in a delivery config body's `emails`.
pub async fn staff_every_recipient(pool: &PgPool, definition_id: &str, config: &Value) {
    let emails: Vec<&str> = config["emails"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|email| email.as_str().expect("a fixture email is a string"))
        .collect();
    make_staff(pool, definition_id, &emails).await;
}
