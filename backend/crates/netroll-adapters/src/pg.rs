// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Postgres repositories: compile-time-checked sqlx queries, no ORM.
//!
//! Times cross this boundary as epoch millis (the domain's currency) and are
//! stored as `timestamptz`.

pub mod abuse_reports;
pub mod accounts;
pub mod admin_search;
pub mod audit_log;
pub mod consents;
mod decode;
pub mod delivery_configs;
pub mod delivery_jobs;
pub mod discovery;
pub mod email_changes;
mod fault;
pub mod favorites;
pub mod health;
pub mod magic_links;
pub mod net_connections;
pub mod net_definitions;
pub mod net_session_roles;
pub mod net_sessions;
pub mod qrz_credentials;
pub mod roster_memory;
pub mod schedules;
pub mod session_events;
pub mod sessions;

use chrono::{DateTime, Utc};
use netroll_domain::admin::PageCursor;
use netroll_domain::ports::storage::Page;

// A stored session record this version of NetRoll can no longer read. Boxed
// inside `sqlx::Error::Decode` so that `fault::storage_error` can downcast to it
// and the refusal is not swallowed into the generic storage failure.
//
// It marks exactly two record shapes, both written before the connection set: a
// `net_sessions.definition_snapshot` with no `connections` key, and a
// `session_events.payload` for `session.started`/`frequency.changed` written
// when a session had one frequency. Neither is translated: such a record has no
// connection to attribute a frequency to, and inventing one would publish a way
// to reach a net that nobody declared.
//
// Mapping every decode failure here would be wrong. The operator is told that
// nothing will bring the log back, and corruption, a writer regression or a row
// written by a newer deploy are all recoverable, so those answer as ordinary
// storage failures.
//
// `Display` and `Error` are written by hand so this crate needs no `thiserror`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UnreplayableLog {
    // The stored column that could not be read. No log line or answer carries it
    // today.
    what: &'static str,
}

impl std::fmt::Display for UnreplayableLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} predates the connection set and can no longer be replayed",
            self.what
        )
    }
}

impl std::error::Error for UnreplayableLog {}

/// Splits an over-fetched `limit + 1` result into a page plus its next cursor.
///
/// `key` reads the ordering `(timestamp, id)` off a row — the same pair the
/// query's `ORDER BY` uses, which is what makes the cursor total.
fn into_page<T>(mut rows: Vec<T>, limit: usize, key: impl Fn(&T) -> (u64, uuid::Uuid)) -> Page<T> {
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let next = if has_more {
        rows.last().map(|row| {
            let (at_millis, id) = key(row);
            PageCursor { at_millis, id }
        })
    } else {
        None
    };
    Page { rows, next }
}

/// Escapes `term` so it reads as a LITERAL inside a `LIKE`/`ILIKE` pattern
/// whose statement declares `ESCAPE '\'`.
///
/// Without this a `%` or `_` a user typed would silently become a wildcard —
/// `_` matching any character turns a precise-looking lookup into a broader one
/// than the caller asked for — and a bare `\` would swallow the character after
/// it. Shared here rather than per call site: four sites across two files test
/// user text against a column this way, and one of them escaping differently
/// is a wildcard nobody can see in a green suite.
pub(crate) fn like_literal(term: &str) -> String {
    term.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// The `%…%` pattern that makes `col ILIKE $n ESCAPE '\'` a case-insensitive
/// SUBSTRING test for `term`, with `term`'s own `%`, `_` and `\` kept literal.
///
/// Built in the adapter, never in a handler or the domain: the wire echoes the
/// user's raw term, and the pattern is a storage detail of how it is matched.
pub(crate) fn like_contains(term: &str) -> String {
    format!("%{}%", like_literal(term))
}

fn utc_from_millis(millis: u64) -> DateTime<Utc> {
    // In-range for any timestamp this app can produce (fails past year 262143).
    // The one caller-controlled source of millis — a page cursor — is range
    // checked in `netroll_domain::admin::parse_cursor`, so a client cannot reach
    // this.
    DateTime::from_timestamp_millis(millis as i64).expect("epoch millis in chrono range")
}

fn millis_from_utc(instant: DateTime<Utc>) -> u64 {
    // Stored timestamps are never pre-1970; clamp instead of wrapping.
    instant.timestamp_millis().max(0) as u64
}
