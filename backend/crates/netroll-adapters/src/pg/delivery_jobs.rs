// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! One row per destination LEG of a session close, planned INSIDE the close
//! transaction. ALL SQL and NO policy: the backoff ladder and the
//! transient/permanent split belong to the app layer. `pending` with a non-NULL
//! `claimed_until` is the ONE representation of "in flight", and `attempts`
//! increments at CLAIM, so a killed attempt still burns one.

use netroll_domain::ports::delivery::{
    DESTINATION_DISCORD, DESTINATION_EMAIL, DESTINATION_WEBHOOK, DeliveryJob, DeliveryJobStore,
    TerminalState,
};
use netroll_domain::ports::storage::StorageFuture;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::fault::storage_error;
use super::{millis_from_utc, utc_from_millis};

/// The `state` value of a leg still owed.
const STATE_PENDING: &str = "pending";

/// Plans the legs for a just-closed session INSIDE the caller's transaction.
///
/// Reads `net_delivery_configs` through the session's definition in the same
/// transaction and writes one leg per armed destination — one per address in
/// `delivery_emails`, one for `webhook_url` if present, one for
/// `discord_webhook_url` if present — and NOTHING when the config is absent or
/// arms no destination, which is the delivery-off no-op preserved
/// as "zero legs planned". `ON CONFLICT DO NOTHING` on the leg's identity makes
/// the plan idempotent, so a re-close that somehow reached it cannot duplicate
/// a leg. Returns the number of legs planned.
///
/// Lives here and is CALLED from `net_sessions::close` so the SQL stays with its
/// table rather than a second table's DDL knowledge migrating into the sessions
/// repo. `pub(super)` because the only legitimate caller is that sibling: an
/// enqueue from anywhere outside the close transaction reintroduces the loss
/// window this table exists to remove.
pub(super) async fn plan_in_tx(
    conn: &mut PgConnection,
    session_id: Uuid,
    closed_at_millis: u64,
) -> Result<u64, sqlx::Error> {
    let config = sqlx::query!(
        r#"SELECT c.delivery_emails, c.webhook_url, c.discord_webhook_url
           FROM net_sessions s
           JOIN net_delivery_configs c ON c.definition_id = s.definition_id
           WHERE s.id = $1"#,
        session_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(config) = config else {
        return Ok(0);
    };

    let mut legs: Vec<(&str, &str)> = config
        .delivery_emails
        .iter()
        .map(|address| (DESTINATION_EMAIL, address.as_str()))
        .collect();
    if config.webhook_url.is_some() {
        legs.push((DESTINATION_WEBHOOK, ""));
    }
    if config.discord_webhook_url.is_some() {
        legs.push((DESTINATION_DISCORD, ""));
    }

    // The first attempt is due the instant the session closed: nothing waits on
    // a tick for the common case, because the close path claims and runs these
    // legs itself right after the commit.
    let due = utc_from_millis(closed_at_millis);
    let mut planned = 0u64;
    for (destination, target) in legs {
        let result = sqlx::query!(
            r#"INSERT INTO net_delivery_jobs
                   (id, session_id, destination, target, next_attempt_at, created_at)
               VALUES ($1, $2, $3, $4, $5, $5)
               ON CONFLICT (session_id, destination, target) DO NOTHING"#,
            Uuid::now_v7(),
            session_id,
            destination,
            target,
            due,
        )
        .execute(&mut *conn)
        .await?;
        planned += result.rows_affected();
    }
    Ok(planned)
}

/// Postgres repository for `net_delivery_jobs`.
#[derive(Clone)]
pub struct DeliveryJobRepo {
    pool: PgPool,
}

impl DeliveryJobRepo {
    /// Wraps the shared connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The sessions with at least one due, unclaimed leg, soonest first.
    ///
    /// The sweeper claims by SESSION, not by leg: a permit buys one session's
    /// delivery and the fold is per session, so a limit counted in legs
    /// could take part of a session now and the rest a tick later, folding the
    /// same event log twice. Ordered by the session's earliest due leg so a
    /// backlog drains oldest-first.
    pub async fn due_sessions(
        &self,
        now_millis: u64,
        limit: i64,
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        let now = utc_from_millis(now_millis);
        let rows = sqlx::query!(
            r#"SELECT session_id, min(next_attempt_at) AS "due!"
                 FROM net_delivery_jobs
                WHERE state = 'pending'
                  AND next_attempt_at <= $1
                  AND claimed_until IS NULL
                GROUP BY session_id
                ORDER BY "due!", session_id
                LIMIT $2"#,
            now,
            limit,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|r| r.session_id).collect())
    }

    /// Claims every due, unclaimed leg of ONE session — the close path's own
    /// claim, taken right after the commit so the common case never waits on a
    /// sweep tick. Same lease, same attempt burn, same `SKIP LOCKED` posture as
    /// [`Self::due_sessions`]; no limit, because a session has at most a handful
    /// of legs (`delivery_emails` is domain-capped, plus at most one webhook and
    /// one Discord).
    pub async fn claim_session(
        &self,
        session_id: Uuid,
        now_millis: u64,
        lease_millis: u64,
    ) -> Result<Vec<DeliveryJob>, sqlx::Error> {
        let now = utc_from_millis(now_millis);
        let lease_until = utc_from_millis(now_millis.saturating_add(lease_millis));
        let rows = sqlx::query!(
            r#"UPDATE net_delivery_jobs
                  SET attempts = attempts + 1,
                      claimed_until = $3,
                      request_sent_at = NULL
                WHERE id IN (
                      SELECT id FROM net_delivery_jobs
                       WHERE session_id = $1
                         AND state = 'pending'
                         AND next_attempt_at <= $2
                         AND claimed_until IS NULL
                       ORDER BY destination, target
                       FOR UPDATE SKIP LOCKED)
            RETURNING id, session_id, destination, target, attempts, request_sent_at,
                      claimed_until"#,
            session_id,
            now,
            lease_until,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| DeliveryJob {
                id: r.id,
                session_id: r.session_id,
                destination: r.destination,
                target: r.target,
                attempts: r.attempts,
                request_sent: r.request_sent_at.is_some(),
                lease_until_millis: r.claimed_until.map(millis_from_utc).unwrap_or_default(),
            })
            .collect())
    }

    /// Every `pending` leg that is currently CLAIMED, whatever its lease says.
    ///
    /// The boot pass's selection. At boot no attempt of this process can be in
    /// flight, so a claim still inside its lease is a DEAD process's claim, not
    /// a live one — the expiry filter that is right for a running tick makes
    /// the boot pass a no-op for exactly the crash it exists to handle, which
    /// is what shipped.
    pub async fn claimed(&self, limit: i64) -> Result<Vec<DeliveryJob>, sqlx::Error> {
        let rows = sqlx::query!(
            r#"SELECT id, session_id, destination, target, attempts, request_sent_at,
                      claimed_until
                 FROM net_delivery_jobs
                WHERE state = 'pending'
                  AND claimed_until IS NOT NULL
                ORDER BY claimed_until, session_id
                LIMIT $1"#,
            limit,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| DeliveryJob {
                id: r.id,
                session_id: r.session_id,
                destination: r.destination,
                target: r.target,
                attempts: r.attempts,
                request_sent: r.request_sent_at.is_some(),
                lease_until_millis: r.claimed_until.map(millis_from_utc).unwrap_or_default(),
            })
            .collect())
    }

    /// The legs whose attempt died in flight: still `pending`, but carrying a
    /// lease that has passed. Read-only — deciding what to do with each is the
    /// app layer's per-destination policy.
    pub async fn interrupted(
        &self,
        now_millis: u64,
        limit: i64,
    ) -> Result<Vec<DeliveryJob>, sqlx::Error> {
        let now = utc_from_millis(now_millis);
        let rows = sqlx::query!(
            r#"SELECT id, session_id, destination, target, attempts, request_sent_at,
                       claimed_until
                 FROM net_delivery_jobs
                WHERE state = 'pending'
                  AND claimed_until IS NOT NULL
                  AND claimed_until <= $1
                ORDER BY claimed_until, session_id
                LIMIT $2"#,
            now,
            limit,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| DeliveryJob {
                id: r.id,
                session_id: r.session_id,
                destination: r.destination,
                target: r.target,
                attempts: r.attempts,
                request_sent: r.request_sent_at.is_some(),
                lease_until_millis: r.claimed_until.map(millis_from_utc).unwrap_or_default(),
            })
            .collect())
    }

    /// Records that a request for this leg has been DISPATCHED to its
    /// destination during the claim in flight.
    ///
    /// Called immediately before the send, never after, because the whole point
    /// is to be durable across a process that dies mid-request. The window this
    /// leaves — written, then the process dies before the request actually
    /// leaves the socket — is deliberately biased towards "possibly sent": for
    /// a destination with no dedupe channel a false "sent" costs one lost
    /// announcement, while a false "not sent" costs a double post, which is
    /// strictly worse.
    ///
    /// Guarded on `state = 'pending'` like the other settle-time writes, so a
    /// leg some other pass already terminated is not resurrected.
    pub async fn mark_request_sent(
        &self,
        id: Uuid,
        now_millis: u64,
        lease_until_millis: u64,
    ) -> Result<(), sqlx::Error> {
        let now = utc_from_millis(now_millis);
        let lease = utc_from_millis(lease_until_millis);
        sqlx::query!(
            r#"UPDATE net_delivery_jobs
                  SET request_sent_at = $2
                WHERE id = $1 AND state = 'pending' AND claimed_until = $3"#,
            id,
            now,
            lease,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Moves a `pending` leg to a terminal state, but only while the caller
    /// still holds the lease it claimed with; returns the rows changed, so `0`
    /// means the lease was lost and the outcome must not be recorded.
    pub async fn mark_terminal(
        &self,
        id: Uuid,
        state: TerminalState,
        now_millis: u64,
        lease_until_millis: u64,
    ) -> Result<u64, sqlx::Error> {
        let now = utc_from_millis(now_millis);
        let lease = utc_from_millis(lease_until_millis);
        let result = sqlx::query!(
            r#"UPDATE net_delivery_jobs
                  SET state = $2, completed_at = $3, claimed_until = NULL
                WHERE id = $1 AND state = 'pending' AND claimed_until = $4"#,
            id,
            state.as_str(),
            now,
            lease,
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Releases a `pending` leg's lease and schedules its next attempt. Used
    /// both for the transient-failure backoff and for recovering an interrupted
    /// attempt whose destination may be retried.
    pub async fn reschedule(
        &self,
        id: Uuid,
        next_attempt_at_millis: u64,
        lease_until_millis: u64,
    ) -> Result<u64, sqlx::Error> {
        let next = utc_from_millis(next_attempt_at_millis);
        let lease = utc_from_millis(lease_until_millis);
        let result = sqlx::query!(
            r#"UPDATE net_delivery_jobs
                  SET claimed_until = NULL, next_attempt_at = $2
                WHERE id = $1 AND state = 'pending' AND claimed_until = $3"#,
            id,
            next,
            lease,
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Marks EVERY still-`pending` leg of a session `skipped` — the whole
    /// session, not the leg that happened to be claimed, because the reason
    /// (a log that can never be folded) is a property of the session. Returns
    /// how many legs moved.
    pub async fn skip_session(
        &self,
        session_id: Uuid,
        now_millis: u64,
    ) -> Result<u64, sqlx::Error> {
        let now = utc_from_millis(now_millis);
        let result = sqlx::query!(
            r#"UPDATE net_delivery_jobs
                  SET state = $2, completed_at = $3, claimed_until = NULL
                WHERE session_id = $1 AND state = 'pending'"#,
            session_id,
            TerminalState::Skipped.as_str(),
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Deletes terminal rows whose `completed_at` is older than the retention
    /// window. Idempotent: a second run over the same cutoff removes nothing.
    /// `pending` rows are never touched, however old — a debt is a debt until
    /// it is settled.
    pub async fn prune_terminal(
        &self,
        now_millis: u64,
        retention_millis: u64,
    ) -> Result<u64, sqlx::Error> {
        let cutoff = utc_from_millis(now_millis.saturating_sub(retention_millis));
        let result = sqlx::query!(
            r#"DELETE FROM net_delivery_jobs
                WHERE state <> $1 AND completed_at IS NOT NULL AND completed_at <= $2"#,
            STATE_PENDING,
            cutoff,
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

impl DeliveryJobStore for DeliveryJobRepo {
    fn due_sessions(&self, now_millis: u64, limit: i64) -> StorageFuture<'_, Vec<Uuid>> {
        Box::pin(async move {
            self.due_sessions(now_millis, limit)
                .await
                .map_err(storage_error)
        })
    }

    fn claim_session(
        &self,
        session_id: Uuid,
        now_millis: u64,
        lease_millis: u64,
    ) -> StorageFuture<'_, Vec<DeliveryJob>> {
        Box::pin(async move {
            self.claim_session(session_id, now_millis, lease_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn claimed(&self, limit: i64) -> StorageFuture<'_, Vec<DeliveryJob>> {
        Box::pin(async move { self.claimed(limit).await.map_err(storage_error) })
    }

    fn interrupted(&self, now_millis: u64, limit: i64) -> StorageFuture<'_, Vec<DeliveryJob>> {
        Box::pin(async move {
            self.interrupted(now_millis, limit)
                .await
                .map_err(storage_error)
        })
    }

    fn mark_request_sent(
        &self,
        id: Uuid,
        now_millis: u64,
        lease_until_millis: u64,
    ) -> StorageFuture<'_, ()> {
        Box::pin(async move {
            self.mark_request_sent(id, now_millis, lease_until_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn mark_terminal(
        &self,
        id: Uuid,
        state: TerminalState,
        now_millis: u64,
        lease_until_millis: u64,
    ) -> StorageFuture<'_, u64> {
        Box::pin(async move {
            self.mark_terminal(id, state, now_millis, lease_until_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn reschedule(
        &self,
        id: Uuid,
        next_attempt_at_millis: u64,
        lease_until_millis: u64,
    ) -> StorageFuture<'_, u64> {
        Box::pin(async move {
            self.reschedule(id, next_attempt_at_millis, lease_until_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn skip_session(&self, session_id: Uuid, now_millis: u64) -> StorageFuture<'_, u64> {
        Box::pin(async move {
            self.skip_session(session_id, now_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn prune_terminal(&self, now_millis: u64, retention_millis: u64) -> StorageFuture<'_, u64> {
        Box::pin(async move {
            self.prune_terminal(now_millis, retention_millis)
                .await
                .map_err(storage_error)
        })
    }
}
