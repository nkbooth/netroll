// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! What every store shares: how it fails, and the page a keyset read answers
//! with. A failure is a class and a code, never the text of one: a database's own
//! message can carry the row it failed on.

use std::fmt;

use strum::{EnumIter, IntoEnumIterator};
use thiserror::Error;

use crate::admin::PageCursor;
use crate::ports::BoxFuture;

/// Whether the store can be reached at all.
pub trait HealthStore {
    /// Asks the store one question, so a store that cannot be reached fails
    /// here and not on the next real request.
    fn ping(&self) -> StorageFuture<'_, ()>;
}

/// The class of one storage failure, logged as a stable kebab string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter)]
pub enum StorageFault {
    /// No pooled connection came free within the acquire timeout.
    PoolTimeout,
    /// The pool was closed.
    PoolClosed,
    /// The connection itself failed: I/O, TLS or the driver's worker.
    Connection,
    /// The server said something the driver did not expect. Not ruled
    /// transient, so it has its own class rather than reading as a dropped
    /// connection.
    Protocol,
    /// Postgres refused or dropped the connection: SQLSTATE class `08`,
    /// `57P01`–`57P03` or `53300`.
    ServerUnavailable,
    /// A constraint the database enforces refused the write.
    Constraint,
    /// A value could not be decoded into its Rust type.
    Decode,
    /// A query expected a row and found none.
    NotFound,
    /// Any other error the database answered with.
    Query,
    /// Anything else the driver reports.
    Other,
}

impl StorageFault {
    /// Every class there is, for a test that must miss none.
    pub fn every() -> impl Iterator<Item = Self> {
        Self::iter()
    }

    /// The stable spelling a log line carries.
    pub fn as_str(self) -> &'static str {
        match self {
            StorageFault::PoolTimeout => "pool-timeout",
            StorageFault::PoolClosed => "pool-closed",
            StorageFault::Connection => "connection",
            StorageFault::Protocol => "protocol",
            StorageFault::ServerUnavailable => "server-unavailable",
            StorageFault::Constraint => "constraint",
            StorageFault::Decode => "decode",
            StorageFault::NotFound => "not-found",
            StorageFault::Query => "query",
            StorageFault::Other => "other",
        }
    }
}

impl fmt::Display for StorageFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A five-character SQLSTATE code. A driver's code is free text, so anything
/// else is refused rather than carried into a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SqlState([u8; 5]);

impl SqlState {
    /// Reads `code`, or answers `None` when it is not five ASCII alphanumerics.
    pub fn parse(code: &str) -> Option<Self> {
        let bytes: [u8; 5] = code.as_bytes().try_into().ok()?;
        bytes
            .iter()
            .all(u8::is_ascii_alphanumeric)
            .then_some(Self(bytes))
    }

    /// The code as text.
    pub fn as_str(&self) -> &str {
        // Five ASCII bytes are always UTF-8, so the fallback is unreachable.
        std::str::from_utf8(&self.0).unwrap_or_default()
    }
}

fn in_parentheses(sqlstate: Option<SqlState>) -> String {
    sqlstate.map_or_else(String::new, |code| format!(" ({})", code.as_str()))
}

/// Why a store could not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum StorageError {
    /// The database or the way to it failed.
    #[error("storage failed: {class}{}", in_parentheses(*sqlstate))]
    Fault {
        /// What kind of failure it was.
        class: StorageFault,
        /// The database's own code, when it answered with one.
        sqlstate: Option<SqlState>,
    },
    /// A stored record is too old for this version to read, for good.
    #[error("{column} is too old for this version to read")]
    Unreplayable {
        /// The stored column that could not be read. No log line or answer
        /// carries it today.
        column: &'static str,
    },
}

/// A fault the database put no code to.
impl From<StorageFault> for StorageError {
    fn from(class: StorageFault) -> Self {
        StorageError::Fault {
            class,
            sqlstate: None,
        }
    }
}

/// What every method of a store answers with.
pub type StorageFuture<'a, T> = BoxFuture<'a, Result<T, StorageError>>;

impl StorageError {
    /// The class a log line names this failure by.
    pub fn class(&self) -> StorageFault {
        match self {
            StorageError::Fault { class, .. } => *class,
            StorageError::Unreplayable { .. } => StorageFault::Decode,
        }
    }

    /// The database's own code, when it answered with one.
    pub fn sqlstate(&self) -> Option<&str> {
        match self {
            StorageError::Fault { sqlstate, .. } => sqlstate.as_ref().map(SqlState::as_str),
            StorageError::Unreplayable { .. } => None,
        }
    }

    /// Whether the caller should retry shortly: the pool or the database could
    /// not be reached, not that the request was wrong.
    pub fn is_transient(&self) -> bool {
        matches!(
            self.class(),
            StorageFault::PoolTimeout
                | StorageFault::PoolClosed
                | StorageFault::Connection
                | StorageFault::ServerUnavailable
        )
    }

    /// Whether a query that expected a row found none.
    pub fn is_not_found(&self) -> bool {
        self.class() == StorageFault::NotFound
    }

    /// Whether this is the one permanent refusal: a record no later try can read.
    pub fn is_unreplayable(&self) -> bool {
        matches!(self, StorageError::Unreplayable { .. })
    }
}

/// One page of a keyset-paginated read.
///
/// `next` is `Some` only when the underlying table actually held another row —
/// the repo probes for it by fetching `limit + 1` and discarding the extra — so
/// a caller can offer "load more" without a wasted round trip that returns
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    /// The rows for this page, at most `limit` of them, in the read's own order.
    pub rows: Vec<T>,
    /// Where the next page resumes, or `None` when this page is the last.
    pub next: Option<PageCursor>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fault(class: StorageFault) -> StorageError {
        StorageError::Fault {
            class,
            sqlstate: None,
        }
    }

    const UNREPLAYABLE: StorageError = StorageError::Unreplayable {
        column: "net_sessions.definition_snapshot",
    };

    #[test]
    fn every_class_is_logged_by_its_documented_spelling() {
        use StorageFault as F;
        let spellings = [
            (F::PoolTimeout, "pool-timeout"),
            (F::PoolClosed, "pool-closed"),
            (F::Connection, "connection"),
            (F::Protocol, "protocol"),
            (F::ServerUnavailable, "server-unavailable"),
            (F::Constraint, "constraint"),
            (F::Decode, "decode"),
            (F::NotFound, "not-found"),
            (F::Query, "query"),
            (F::Other, "other"),
        ];
        assert_eq!(
            spellings.len(),
            F::every().count(),
            "a class has no spelling"
        );
        for (class, spelling) in spellings {
            assert_eq!(class.as_str(), spelling, "{class:?}");
            assert_eq!(class.to_string(), spelling, "{class:?} displays as it logs");
        }
    }

    #[test]
    fn a_sqlstate_is_five_ascii_alphanumerics_and_nothing_else() {
        for code in ["23505", "57P01", "08P01", "abcde"] {
            let parsed = SqlState::parse(code);
            assert_eq!(parsed.as_ref().map(SqlState::as_str), Some(code));
        }
        // The last one is five BYTES and four characters.
        for code in [
            "",
            "2350",
            "235051",
            "a@b.c",
            "op@example.com",
            "23 05",
            "é505",
        ] {
            assert_eq!(SqlState::parse(code), None, "{code:?}");
        }
    }

    #[test]
    fn a_fault_answers_its_own_class_and_code() {
        for class in StorageFault::every() {
            assert_eq!(fault(class).class(), class);
            assert_eq!(fault(class).sqlstate(), None, "{class:?}");
        }
        let refused = StorageError::Fault {
            class: StorageFault::Constraint,
            sqlstate: SqlState::parse("23505"),
        };
        assert_eq!(refused.sqlstate(), Some("23505"));
    }

    #[test]
    fn exactly_the_unreachable_classes_are_transient() {
        use StorageFault as F;
        let transient: Vec<F> = F::every().filter(|c| fault(*c).is_transient()).collect();
        assert_eq!(
            transient,
            [
                F::PoolTimeout,
                F::PoolClosed,
                F::Connection,
                F::ServerUnavailable
            ]
        );
    }

    #[test]
    fn exactly_the_missing_row_is_not_found() {
        let found: Vec<StorageFault> = StorageFault::every()
            .filter(|c| fault(*c).is_not_found())
            .collect();
        assert_eq!(found, [StorageFault::NotFound]);
    }

    #[test]
    fn an_unreplayable_record_is_a_decode_fault_no_retry_can_mend() {
        assert!(UNREPLAYABLE.is_unreplayable());
        assert_eq!(UNREPLAYABLE.class(), StorageFault::Decode);
        assert_eq!(UNREPLAYABLE.sqlstate(), None);
        assert!(!UNREPLAYABLE.is_transient());
        assert!(!UNREPLAYABLE.is_not_found());
        let mistaken: Vec<StorageFault> = StorageFault::every()
            .filter(|c| fault(*c).is_unreplayable())
            .collect();
        assert_eq!(mistaken, [], "an ordinary decode fault may yet be mended");
    }

    #[test]
    fn a_failure_reads_as_its_class_its_code_and_its_column() {
        for class in StorageFault::every() {
            assert!(fault(class).to_string().contains(class.as_str()));
        }
        let refused = StorageError::Fault {
            class: StorageFault::Constraint,
            sqlstate: SqlState::parse("23505"),
        };
        assert!(refused.to_string().contains("23505"));
        assert!(
            UNREPLAYABLE
                .to_string()
                .contains("net_sessions.definition_snapshot")
        );
    }

    #[test]
    fn a_failure_owns_nothing_so_it_can_hold_no_text_of_its_cause() {
        assert!(!std::mem::needs_drop::<StorageError>());
    }
}
