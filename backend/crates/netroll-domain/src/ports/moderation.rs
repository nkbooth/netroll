// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Abuse reports, the admin search and the audit log.

use serde_json::Value;
use uuid::Uuid;

use crate::admin::PageCursor;
use crate::audit::AuditEntry;
use crate::ports::storage::{Page, StorageFuture};

/// Abuse reports, and whether an admin has resolved them.
pub trait AbuseReportStore {
    /// Records a report and returns its id.
    fn record<'a>(
        &'a self,
        body: &'a str,
        reporter_contact: Option<&'a str>,
        context_url: Option<&'a str>,
        now_millis: u64,
    ) -> StorageFuture<'a, Uuid>;

    /// One page of the unresolved reports, oldest first.
    fn list_unresolved_page(
        &self,
        limit: usize,
        cursor: Option<PageCursor>,
    ) -> StorageFuture<'_, Page<StoredAbuseReport>>;

    /// Resolves the report, as one write with the audit row
    /// [`report_resolved`](crate::audit::report_resolved) builds for
    /// `resolved_by`. A repeat keeps the first resolution and still writes its
    /// row. A missing report is a not-found error.
    fn resolve_audited(
        &self,
        id: Uuid,
        resolved_by: Uuid,
        now_millis: u64,
    ) -> StorageFuture<'_, ResolveOutcome>;
}

/// The bounded searches behind the admin dashboard.
pub trait AdminSearchStore {
    /// Accounts whose callsign or display name starts with `term`. Never
    /// matches an email.
    fn accounts_by_prefix<'a>(
        &'a self,
        term: &'a str,
        limit: i64,
    ) -> StorageFuture<'a, Vec<SearchHit>>;

    /// The account with exactly this normalized email. Exact, so the search
    /// cannot be used to harvest addresses.
    fn account_by_exact_email<'a>(&'a self, email: &'a str)
    -> StorageFuture<'a, Option<SearchHit>>;

    /// Nets whose title contains `term`.
    fn net_definitions_by_title<'a>(
        &'a self,
        term: &'a str,
        limit: i64,
    ) -> StorageFuture<'a, Vec<SearchHit>>;

    /// Sessions whose title contained `term` when they ran, whatever the net is
    /// called now.
    fn net_sessions_by_snapshot_title<'a>(
        &'a self,
        term: &'a str,
        limit: i64,
    ) -> StorageFuture<'a, Vec<SearchHit>>;

    /// What a bare id names, and its type. The only way to reach an abuse
    /// report.
    fn by_id(&self, id: Uuid) -> StorageFuture<'_, Option<(&'static str, SearchHit)>>;
}

/// The append-only audit log. An audited write appends its own row, so this
/// port only records views and reads.
pub trait AuditLogStore {
    /// Appends one row and returns its id.
    fn append<'a>(&'a self, entry: &'a AuditEntry, now_millis: u64) -> StorageFuture<'a, Uuid>;

    /// One page of the log, newest first, narrowed by any of actor, action and
    /// object. An object matches as the target, as the session or as the net a
    /// row concerns.
    fn list_page_filtered<'a>(
        &'a self,
        limit: usize,
        cursor: Option<PageCursor>,
        actor: Option<Uuid>,
        action: Option<&'a str>,
        object: Option<Uuid>,
    ) -> StorageFuture<'a, Page<StoredAuditEntry>>;
}

/// A recorded abuse report as read back for the admin review queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAbuseReport {
    /// UUIDv7 primary key.
    pub id: Uuid,
    /// When the report was filed, epoch millis.
    pub created_at_millis: u64,
    /// Optional free-text contact the reporter chose to leave.
    pub reporter_contact: Option<String>,
    /// The free-text report body.
    pub body: String,
    /// Optional URL the reporter was viewing when they filed.
    pub context_url: Option<String>,
    /// When an admin resolved it, epoch millis; `None` while unresolved.
    pub resolved_at_millis: Option<u64>,
    /// The admin account id that resolved it; `None` while unresolved.
    pub resolved_by: Option<Uuid>,
}

/// Outcome of an [`AbuseReportStore::resolve_audited`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveOutcome {
    /// The report was unresolved and is now marked resolved by this call.
    Resolved,
    /// The report was already resolved; this call left it unmoved.
    AlreadyResolved,
}

/// One matched object, flattened to what an admin needs to identify it and
/// pivot from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// The object's id — the value the audit filters and action endpoints take.
    pub id: Uuid,
    /// Primary human label (callsign, net title, …). May be absent when the
    /// object has none (an account with no callsign yet).
    pub label: Option<String>,
    /// Secondary detail (email, lifecycle, …).
    pub sublabel: Option<String>,
    /// When an admin disabled this account, epoch millis. Accounts only.
    pub disabled_at_millis: Option<u64>,
    /// When this object was archived/deleted, epoch millis.
    pub inactive_at_millis: Option<u64>,
}

/// An appended audit record as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAuditEntry {
    /// UUIDv7 primary key.
    pub id: Uuid,
    /// When the action occurred, epoch millis.
    pub occurred_at_millis: u64,
    /// The acting account.
    pub actor_account_id: Uuid,
    /// The action verb.
    pub action: String,
    /// The target kind, when set.
    pub target_type: Option<String>,
    /// The target id, when set.
    pub target_id: Option<Uuid>,
    /// The non-secret metadata blob, when set.
    pub metadata: Option<Value>,
    /// The session this action happened in, when it happened in one.
    pub context_session_id: Option<Uuid>,
    /// The net definition this action concerns, when it concerns one.
    pub context_definition_id: Option<Uuid>,
}
