// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Per-net delivery configuration. The `webhook_secret` is minted ONCE and
//! survives later URL edits via `COALESCE(existing, candidate)`; clearing the
//! URL nulls it. Stored RECOVERABLE because delivery must read it back to SIGN,
//! never carried into the HTTP-facing read model, and read with its URL from
//! the SAME row, or a signature would span two config generations.

use netroll_domain::net::delivery::DeliveryConfigFields;
use netroll_domain::ports::nets::{DeliveryConfig, DeliveryConfigStore, SetOutcome};
use netroll_domain::ports::storage::StorageFuture;
use sqlx::PgPool;
use uuid::Uuid;

use super::fault::storage_error;
use super::utc_from_millis;

/// Postgres repository for `net_delivery_configs`.
#[derive(Clone)]
pub struct DeliveryConfigRepo {
    pool: PgPool,
}

impl DeliveryConfigRepo {
    /// Wraps the shared connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Reads the delivery config for `definition_id`, or `None` when no row
    /// exists (a net that has never configured delivery). The secret plaintext
    /// never leaves storage — only `webhook_secret_set`.
    pub async fn get(&self, definition_id: Uuid) -> Result<Option<DeliveryConfig>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT delivery_emails,
                      webhook_url,
                      discord_webhook_url,
                      (webhook_secret IS NOT NULL) AS "webhook_secret_set!"
               FROM net_delivery_configs
               WHERE definition_id = $1"#,
            definition_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| DeliveryConfig {
            emails: r.delivery_emails,
            webhook_url: r.webhook_url,
            webhook_secret_set: r.webhook_secret_set,
            discord_webhook_url: r.discord_webhook_url,
        }))
    }

    /// Upserts the 1:1 delivery config for `definition_id`.
    ///
    /// `minted_secret` is a freshly generated candidate the caller supplies when
    /// the config carries a webhook URL; it is applied ONLY on the first webhook
    /// set and preserved verbatim across later URL edits (the `COALESCE`).
    /// Clearing the webhook (`fields.webhook_url == None`) nulls both the URL and
    /// the secret. Returns a [`SetOutcome`] whose `minted_secret` is `Some` only
    /// when this call actually minted a new secret — the reveal-once signal.
    pub async fn set(
        &self,
        definition_id: Uuid,
        fields: &DeliveryConfigFields,
        minted_secret: Option<&str>,
        now_millis: u64,
    ) -> Result<SetOutcome, sqlx::Error> {
        let now = utc_from_millis(now_millis);
        // The candidate is only meaningful alongside a webhook URL; with no URL
        // there is nothing to sign, so no secret is stored.
        let insert_secret: Option<&str> = fields.webhook_url.as_deref().and(minted_secret);

        let row = sqlx::query!(
            r#"INSERT INTO net_delivery_configs
                   (definition_id, delivery_emails, webhook_url, webhook_secret,
                    discord_webhook_url, created_at, updated_at)
               VALUES ($1, $2, $3, $4, $6, $5, $5)
               ON CONFLICT (definition_id) DO UPDATE SET
                   delivery_emails = excluded.delivery_emails,
                   webhook_url = excluded.webhook_url,
                   -- Preserve an existing secret across a URL edit (mint once);
                   -- drop it when the webhook itself is cleared.
                   webhook_secret = CASE
                       WHEN excluded.webhook_url IS NULL THEN NULL
                       ELSE COALESCE(net_delivery_configs.webhook_secret, excluded.webhook_secret)
                   END,
                   -- A plain replace: Discord mints nothing, so there is no
                   -- COALESCE to preserve and a PUT that omits the field
                   -- clears it (the same replace semantics `webhook_url` and
                   -- `delivery_emails` already have).
                   discord_webhook_url = excluded.discord_webhook_url,
                   updated_at = excluded.updated_at
               RETURNING webhook_secret"#,
            definition_id,
            &fields.emails,
            fields.webhook_url.as_deref(),
            insert_secret,
            now,
            fields.discord_webhook_url.as_deref(),
        )
        .fetch_one(&self.pool)
        .await?;

        // A fresh mint happened iff the stored secret is exactly the candidate
        // we passed (a preserved older secret is a different random value; a
        // cleared webhook stored NULL).
        let minted = match (minted_secret, row.webhook_secret.as_deref()) {
            (Some(candidate), Some(stored)) if candidate == stored => Some(candidate.to_owned()),
            _ => None,
        };
        Ok(SetOutcome {
            minted_secret: minted,
        })
    }

    /// Clears the delivery config for `definition_id` — deletes the row, the
    /// "delivery off" state. Idempotent: clearing a config-less net is a
    /// no-op (the `clear_schedule` posture).
    pub async fn clear(&self, definition_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "DELETE FROM net_delivery_configs WHERE definition_id = $1",
            definition_id,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Delivery-only accessor for the stored plaintext webhook secret.
    ///
    /// Returns `None` when the net has no config, or a config with no webhook.
    /// Deliberately separate from [`get`](Self::get) so the plaintext secret
    /// can never leak into the HTTP-facing [`DeliveryConfig`] read model.
    /// delivery path uses [`Self::webhook_target`] instead (URL +
    /// secret paired from one read); this accessor is kept for its own
    /// focused lifecycle tests.
    pub async fn webhook_secret(&self, definition_id: Uuid) -> Result<Option<String>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT webhook_secret FROM net_delivery_configs WHERE definition_id = $1",
            definition_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|r| r.webhook_secret))
    }

    /// Reads the current webhook URL and secret TOGETHER, in ONE query.
    ///
    /// Delivery must sign and POST a URL and secret drawn from the SAME config
    /// generation. Reading the URL from an earlier snapshot (e.g. `get`, taken
    /// before a slow email fan-out) and the secret from a later, separate query
    /// left a window where an owner's mid-flight config edit — clearing the
    /// webhook and reconfiguring a new URL, which mints a new secret — could
    /// pair the FRESH secret with the STALE (changed or removed) URL. This
    /// accessor closes that window: both columns come from one row read,
    /// immediately before use. Returns `None` when there is no config row, or
    /// the row has no webhook URL configured (delivery-off or email-only); the
    /// inner `Option<String>` is `None` only in the data-anomaly case (a
    /// webhook URL with no stored secret — the caller must record and skip,
    /// never fabricate one).
    pub async fn webhook_target(
        &self,
        definition_id: Uuid,
    ) -> Result<Option<(String, Option<String>)>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT webhook_url, webhook_secret FROM net_delivery_configs WHERE definition_id = $1",
            definition_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|r| {
            let url = r.webhook_url?;
            Some((url, r.webhook_secret))
        }))
    }

    /// The CURRENT address list for a definition, read fresh at send time.
    ///
    /// The email leg decided "was this address cleared?" from the snapshot the
    /// executor took at the top of a delivery, while the webhook and Discord
    /// legs each re-read their own target — so an address removed mid-delivery
    /// was still mailed while an equivalently-timed webhook removal was
    /// skipped. The story's own ruling is that targets are re-resolved at send,
    /// every attempt; this is the email leg's half of it.
    pub async fn delivery_emails(&self, definition_id: Uuid) -> Result<Vec<String>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT delivery_emails FROM net_delivery_configs WHERE definition_id = $1"#,
            definition_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.delivery_emails).unwrap_or_default())
    }

    /// The emails that may receive this definition's summary: every verified
    /// account, not pending deletion and not disabled, that owns the net or
    /// was granted net control, logger or relay on any of its sessions, live
    /// or closed.
    ///
    /// Grants are per session and closed sessions are kept, so "any session"
    /// is what lets a save on a net with no live session mean anything. The
    /// staff roles are listed, not "anything but participant": the role column
    /// carries no CHECK, so a role added later stays out until it is added
    /// here on purpose. The strip migration repeats this predicate; a test
    /// holds the two together.
    pub async fn eligible_recipients(
        &self,
        definition_id: Uuid,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar!(
            r#"SELECT a.email
                 FROM accounts a
                WHERE a.email_verified_at IS NOT NULL
                  AND a.deleted_at IS NULL
                  AND a.disabled_at IS NULL
                  AND a.id IN (
                      SELECT o.account_id
                        FROM net_definition_owners o
                       WHERE o.net_definition_id = $1
                      UNION
                      SELECT r.account_id
                        FROM net_session_roles r
                        JOIN net_sessions s ON s.id = r.net_session_id
                       WHERE s.definition_id = $1
                         AND r.role IN ('net-control', 'logger', 'relay')
                  )"#,
            definition_id,
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Re-reads the Discord webhook URL immediately before use.
    ///
    /// Separate from [`Self::webhook_target`] rather than a third member of its
    /// tuple: a positional `(String, Option<String>)` is already at the limit of
    /// what a call site can destructure without mis-ordering, and Discord has no
    /// secret to pair.
    ///
    /// It exists for the same REASON as `webhook_target` though, narrowed: the
    /// deliverer's top-level config snapshot is taken before the fold and before
    /// the concurrent fan-out, so a URL read from it may be one the owner has
    /// since cleared. There is no secret-vs-URL generation race here (Discord
    /// has no secret), but there IS the plain stale-URL one — announcing a closed
    /// net into a channel the owner just disconnected. Returns `None` when there
    /// is no config row or no Discord destination on it.
    pub async fn discord_target(&self, definition_id: Uuid) -> Result<Option<String>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT discord_webhook_url FROM net_delivery_configs WHERE definition_id = $1",
            definition_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|r| r.discord_webhook_url))
    }
}

impl DeliveryConfigStore for DeliveryConfigRepo {
    fn get(&self, definition_id: Uuid) -> StorageFuture<'_, Option<DeliveryConfig>> {
        Box::pin(async move { self.get(definition_id).await.map_err(storage_error) })
    }

    fn set<'a>(
        &'a self,
        definition_id: Uuid,
        fields: &'a DeliveryConfigFields,
        minted_secret: Option<&'a str>,
        now_millis: u64,
    ) -> StorageFuture<'a, SetOutcome> {
        Box::pin(async move {
            self.set(definition_id, fields, minted_secret, now_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn clear(&self, definition_id: Uuid) -> StorageFuture<'_, ()> {
        Box::pin(async move { self.clear(definition_id).await.map_err(storage_error) })
    }

    fn webhook_target(
        &self,
        definition_id: Uuid,
    ) -> StorageFuture<'_, Option<(String, Option<String>)>> {
        Box::pin(async move {
            self.webhook_target(definition_id)
                .await
                .map_err(storage_error)
        })
    }

    fn delivery_emails(&self, definition_id: Uuid) -> StorageFuture<'_, Vec<String>> {
        Box::pin(async move {
            self.delivery_emails(definition_id)
                .await
                .map_err(storage_error)
        })
    }

    fn eligible_recipients(&self, definition_id: Uuid) -> StorageFuture<'_, Vec<String>> {
        Box::pin(async move {
            self.eligible_recipients(definition_id)
                .await
                .map_err(storage_error)
        })
    }

    fn discord_target(&self, definition_id: Uuid) -> StorageFuture<'_, Option<String>> {
        Box::pin(async move {
            self.discord_target(definition_id)
                .await
                .map_err(storage_error)
        })
    }
}
