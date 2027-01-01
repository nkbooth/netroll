// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Storage for public abuse reports.
//!
//! Free-text, recorded server-side for an administrator to action later. No
//! structured per-net or per-account target FK, and no reporter account FK —
//! the reporter may be unauthenticated.

use netroll_domain::admin::PageCursor;
use netroll_domain::audit::{AuditEntry, report_resolved};
use netroll_domain::ports::moderation::{AbuseReportStore, ResolveOutcome, StoredAbuseReport};
use netroll_domain::ports::storage::{Page, StorageFuture};
use sqlx::PgPool;
use uuid::Uuid;

use super::fault::storage_error;
use super::{into_page, millis_from_utc, utc_from_millis};

/// Postgres repository for `abuse_reports`.
#[derive(Clone)]
pub struct AbuseReportRepo {
    pool: PgPool,
}

impl AbuseReportRepo {
    /// Wraps the shared connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Records a submitted report, returning its generated id. Times enter as
    /// the caller's injected `now` (never the DB clock). The body is bounded by
    /// the handler before it reaches here.
    pub async fn record(
        &self,
        body: &str,
        reporter_contact: Option<&str>,
        context_url: Option<&str>,
        now_millis: u64,
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO abuse_reports (id, created_at, reporter_contact, body, context_url)
             VALUES ($1, $2, $3, $4, $5)",
            id,
            utc_from_millis(now_millis),
            reporter_contact,
            body,
            context_url,
        )
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// One page of the unresolved queue, oldest first — the only queue read
    /// this repo offers (`ViewReports`), because the admin dashboard must not
    /// serialize the whole backlog per view.
    ///
    /// Keyset, not offset: `cursor` is the previous page's last row, so a report
    /// resolved between two page fetches cannot shift rows across the boundary
    /// and hide one. The `id` tiebreak is load-bearing — `created_at` alone is
    /// not unique.
    pub async fn list_unresolved_page(
        &self,
        limit: usize,
        cursor: Option<PageCursor>,
    ) -> Result<Page<StoredAbuseReport>, sqlx::Error> {
        let after_at = cursor.map(|c| utc_from_millis(c.at_millis));
        let after_id = cursor.map(|c| c.id);
        let rows = sqlx::query!(
            "SELECT id, created_at, reporter_contact, body, context_url, resolved_at, resolved_by
             FROM abuse_reports
             WHERE resolved_at IS NULL
               AND ($1::timestamptz IS NULL OR (created_at, id) > ($1, $2))
             ORDER BY created_at ASC, id ASC
             LIMIT $3",
            after_at,
            after_id,
            // Over-fetch by one to learn whether a further page exists.
            (limit as i64) + 1,
        )
        .fetch_all(&self.pool)
        .await?;

        let rows: Vec<StoredAbuseReport> = rows
            .into_iter()
            .map(|r| StoredAbuseReport {
                id: r.id,
                created_at_millis: millis_from_utc(r.created_at),
                reporter_contact: r.reporter_contact,
                body: r.body,
                context_url: r.context_url,
                resolved_at_millis: r.resolved_at.map(millis_from_utc),
                resolved_by: r.resolved_by,
            })
            .collect();
        Ok(into_page(rows, limit, |r| (r.created_at_millis, r.id)))
    }

    /// Marks report `id` resolved by admin `resolved_by` (`ResolveReport`).
    /// Idempotent: a re-resolve is [`ResolveOutcome::AlreadyResolved`] and does
    /// not move the original `resolved_at`. A missing report is
    /// [`sqlx::Error::RowNotFound`].
    pub async fn resolve(
        &self,
        id: Uuid,
        resolved_by: Uuid,
        now_millis: u64,
    ) -> Result<ResolveOutcome, sqlx::Error> {
        self.resolve_audited(id, resolved_by, now_millis, |_| None)
            .await
    }

    /// [`Self::resolve`], appending the audit row `audit` builds from the
    /// outcome inside the same transaction.
    pub async fn resolve_audited(
        &self,
        id: Uuid,
        resolved_by: Uuid,
        now_millis: u64,
        audit: impl FnOnce(ResolveOutcome) -> Option<AuditEntry>,
    ) -> Result<ResolveOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let updated = sqlx::query!(
            "UPDATE abuse_reports SET resolved_at = $2, resolved_by = $3
             WHERE id = $1 AND resolved_at IS NULL
             RETURNING id",
            id,
            utc_from_millis(now_millis),
            resolved_by,
        )
        .fetch_optional(&mut *tx)
        .await?;

        let outcome = match updated {
            Some(_) => ResolveOutcome::Resolved,
            None => {
                let exists = sqlx::query!("SELECT id FROM abuse_reports WHERE id = $1", id)
                    .fetch_optional(&mut *tx)
                    .await?;
                if exists.is_none() {
                    tx.rollback().await?;
                    return Err(sqlx::Error::RowNotFound);
                }
                ResolveOutcome::AlreadyResolved
            }
        };
        super::audit_log::append_some_in(&mut tx, audit(outcome), now_millis).await?;
        tx.commit().await?;
        Ok(outcome)
    }
}

impl AbuseReportStore for AbuseReportRepo {
    fn record<'a>(
        &'a self,
        body: &'a str,
        reporter_contact: Option<&'a str>,
        context_url: Option<&'a str>,
        now_millis: u64,
    ) -> StorageFuture<'a, Uuid> {
        Box::pin(async move {
            self.record(body, reporter_contact, context_url, now_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn list_unresolved_page(
        &self,
        limit: usize,
        cursor: Option<PageCursor>,
    ) -> StorageFuture<'_, Page<StoredAbuseReport>> {
        Box::pin(async move {
            self.list_unresolved_page(limit, cursor)
                .await
                .map_err(storage_error)
        })
    }

    fn resolve_audited(
        &self,
        id: Uuid,
        resolved_by: Uuid,
        now_millis: u64,
    ) -> StorageFuture<'_, ResolveOutcome> {
        Box::pin(async move {
            self.resolve_audited(id, resolved_by, now_millis, |outcome| {
                Some(report_resolved(resolved_by, id, outcome))
            })
            .await
            .map_err(storage_error)
        })
    }
}
