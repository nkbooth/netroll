// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Turns the driver's error into the domain's, at the one place a repository's
//! answer crosses a port. The driver's text can carry the row it failed on, so
//! only the class and the SQLSTATE go through.

use netroll_domain::ports::storage::{SqlState, StorageError, StorageFault};

use super::UnreplayableLog;

/// What a port answers with for `error`.
///
/// The marker is asked for first: it travels inside an ordinary decode error,
/// and read as one it would invite the retry that can never work.
pub(super) fn storage_error(error: sqlx::Error) -> StorageError {
    if let sqlx::Error::Decode(inner) = &error
        && let Some(marker) = inner.downcast_ref::<UnreplayableLog>()
    {
        return StorageError::Unreplayable {
            column: marker.what,
        };
    }
    StorageError::Fault {
        class: classify(&error),
        sqlstate: sqlstate(&error),
    }
}

// Classifies `error` without reading its message.
fn classify(error: &sqlx::Error) -> StorageFault {
    match error {
        sqlx::Error::PoolTimedOut => StorageFault::PoolTimeout,
        sqlx::Error::PoolClosed => StorageFault::PoolClosed,
        sqlx::Error::Io(_) | sqlx::Error::Tls(_) | sqlx::Error::WorkerCrashed => {
            StorageFault::Connection
        }
        sqlx::Error::Protocol(_) => StorageFault::Protocol,
        sqlx::Error::Database(database) => classify_database(database.as_ref(), error),
        sqlx::Error::RowNotFound => StorageFault::NotFound,
        sqlx::Error::Decode(_)
        | sqlx::Error::ColumnDecode { .. }
        | sqlx::Error::TypeNotFound { .. }
        | sqlx::Error::ColumnNotFound(_)
        | sqlx::Error::ColumnIndexOutOfBounds { .. } => StorageFault::Decode,
        _ => StorageFault::Other,
    }
}

fn classify_database(
    database: &dyn sqlx::error::DatabaseError,
    error: &sqlx::Error,
) -> StorageFault {
    if sqlstate(error).is_some_and(|code| is_unavailable_sqlstate(code.as_str())) {
        StorageFault::ServerUnavailable
    } else if matches!(database.kind(), sqlx::error::ErrorKind::Other) {
        StorageFault::Query
    } else {
        StorageFault::Constraint
    }
}

// Connection exception (class `08`), admin or crash shutdown, cannot connect
// now, and too many connections: the codes Postgres answers with when it is
// unreachable rather than when the statement is wrong.
fn is_unavailable_sqlstate(code: &str) -> bool {
    code.starts_with("08") || matches!(code, "57P01" | "57P02" | "57P03" | "53300")
}

// The five-character SQLSTATE of a database error, and nothing else of it.
fn sqlstate(error: &sqlx::Error) -> Option<SqlState> {
    SqlState::parse(&error.as_database_error()?.code()?)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::error::Error as StdError;
    use std::fmt;

    use sqlx::error::{DatabaseError, ErrorKind};

    use super::*;

    // A database error with a chosen SQLSTATE and kind, and a message that
    // stands in for row text no class may carry.
    #[derive(Debug)]
    struct StubDatabaseError {
        code: Option<&'static str>,
        kind: ErrorKind,
    }

    impl fmt::Display for StubDatabaseError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("Failing row contains (op@example.com)")
        }
    }

    impl StdError for StubDatabaseError {}

    impl DatabaseError for StubDatabaseError {
        fn message(&self) -> &str {
            "Failing row contains (op@example.com)"
        }
        fn code(&self) -> Option<Cow<'_, str>> {
            self.code.map(Cow::Borrowed)
        }
        fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
            self
        }
        fn kind(&self) -> ErrorKind {
            match self.kind {
                ErrorKind::UniqueViolation => ErrorKind::UniqueViolation,
                ErrorKind::ForeignKeyViolation => ErrorKind::ForeignKeyViolation,
                ErrorKind::NotNullViolation => ErrorKind::NotNullViolation,
                ErrorKind::CheckViolation => ErrorKind::CheckViolation,
                ErrorKind::ExclusionViolation => ErrorKind::ExclusionViolation,
                _ => ErrorKind::Other,
            }
        }
    }

    fn database(code: Option<&'static str>, kind: ErrorKind) -> sqlx::Error {
        sqlx::Error::Database(Box::new(StubDatabaseError { code, kind }))
    }

    fn boxed(text: &str) -> Box<dyn StdError + Send + Sync> {
        text.to_owned().into()
    }

    // Every `sqlx::Error` a test can build, with its class and whether it is
    // one a client retries.
    fn every_error() -> Vec<(&'static str, sqlx::Error, StorageFault, bool)> {
        use StorageFault as F;
        vec![
            (
                "PoolTimedOut",
                sqlx::Error::PoolTimedOut,
                F::PoolTimeout,
                true,
            ),
            ("PoolClosed", sqlx::Error::PoolClosed, F::PoolClosed, true),
            (
                "Io",
                sqlx::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset)),
                F::Connection,
                true,
            ),
            (
                "Tls",
                sqlx::Error::Tls(boxed("handshake")),
                F::Connection,
                true,
            ),
            (
                "WorkerCrashed",
                sqlx::Error::WorkerCrashed,
                F::Connection,
                true,
            ),
            (
                "Protocol",
                sqlx::Error::Protocol("unexpected".into()),
                F::Protocol,
                false,
            ),
            (
                "08000",
                database(Some("08000"), ErrorKind::Other),
                F::ServerUnavailable,
                true,
            ),
            (
                "08006",
                database(Some("08006"), ErrorKind::Other),
                F::ServerUnavailable,
                true,
            ),
            (
                "08P01",
                database(Some("08P01"), ErrorKind::Other),
                F::ServerUnavailable,
                true,
            ),
            (
                "57P01",
                database(Some("57P01"), ErrorKind::Other),
                F::ServerUnavailable,
                true,
            ),
            (
                "57P02",
                database(Some("57P02"), ErrorKind::Other),
                F::ServerUnavailable,
                true,
            ),
            (
                "57P03",
                database(Some("57P03"), ErrorKind::Other),
                F::ServerUnavailable,
                true,
            ),
            (
                "53300",
                database(Some("53300"), ErrorKind::Other),
                F::ServerUnavailable,
                true,
            ),
            (
                "57014 cancel",
                database(Some("57014"), ErrorKind::Other),
                F::Query,
                false,
            ),
            (
                "57P04 dropped",
                database(Some("57P04"), ErrorKind::Other),
                F::Query,
                false,
            ),
            (
                "53200 oom",
                database(Some("53200"), ErrorKind::Other),
                F::Query,
                false,
            ),
            (
                "40001 serialize",
                database(Some("40001"), ErrorKind::Other),
                F::Query,
                false,
            ),
            (
                "40P01 deadlock",
                database(Some("40P01"), ErrorKind::Other),
                F::Query,
                false,
            ),
            (
                "P0001 raise",
                database(Some("P0001"), ErrorKind::Other),
                F::Query,
                false,
            ),
            ("no code", database(None, ErrorKind::Other), F::Query, false),
            (
                "23505 unique",
                database(Some("23505"), ErrorKind::UniqueViolation),
                F::Constraint,
                false,
            ),
            (
                "23503 fk",
                database(Some("23503"), ErrorKind::ForeignKeyViolation),
                F::Constraint,
                false,
            ),
            (
                "23502 not null",
                database(Some("23502"), ErrorKind::NotNullViolation),
                F::Constraint,
                false,
            ),
            (
                "23514 check",
                database(Some("23514"), ErrorKind::CheckViolation),
                F::Constraint,
                false,
            ),
            (
                "23P01 exclusion",
                database(Some("23P01"), ErrorKind::ExclusionViolation),
                F::Constraint,
                false,
            ),
            ("RowNotFound", sqlx::Error::RowNotFound, F::NotFound, false),
            (
                "Decode",
                sqlx::Error::Decode(boxed("bad")),
                F::Decode,
                false,
            ),
            (
                "ColumnDecode",
                sqlx::Error::ColumnDecode {
                    index: "0".into(),
                    source: boxed("bad"),
                },
                F::Decode,
                false,
            ),
            (
                "TypeNotFound",
                sqlx::Error::TypeNotFound {
                    type_name: "x".into(),
                },
                F::Decode,
                false,
            ),
            (
                "ColumnNotFound",
                sqlx::Error::ColumnNotFound("x".into()),
                F::Decode,
                false,
            ),
            (
                "ColumnIndexOutOfBounds",
                sqlx::Error::ColumnIndexOutOfBounds { index: 3, len: 1 },
                F::Decode,
                false,
            ),
            (
                "Configuration",
                sqlx::Error::Configuration(boxed("x")),
                F::Other,
                false,
            ),
            (
                "InvalidArgument",
                sqlx::Error::InvalidArgument("x".into()),
                F::Other,
                false,
            ),
            ("Encode", sqlx::Error::Encode(boxed("x")), F::Other, false),
            (
                "AnyDriverError",
                sqlx::Error::AnyDriverError(boxed("x")),
                F::Other,
                false,
            ),
            ("BeginFailed", sqlx::Error::BeginFailed, F::Other, false),
            (
                "Migrate",
                sqlx::Error::Migrate(Box::new(sqlx::migrate::MigrateError::VersionMissing(1))),
                F::Other,
                false,
            ),
            (
                "InvalidSavePointStatement",
                sqlx::Error::InvalidSavePointStatement,
                F::Other,
                false,
            ),
        ]
    }

    #[test]
    fn every_constructible_sqlx_error_lands_in_its_class() {
        let wrong: Vec<String> = every_error()
            .into_iter()
            .map(|(name, error, class, _)| (name, storage_error(error).class(), class))
            .filter(|(_, actual, class)| actual != class)
            .map(|(name, actual, class)| format!("{name}: {actual:?}, expected {class:?}"))
            .collect();
        assert!(wrong.is_empty(), "misclassified:\n{}", wrong.join("\n"));
    }

    #[test]
    fn exactly_the_ruled_faults_are_transient() {
        let wrong: Vec<String> = every_error()
            .into_iter()
            .map(|(name, error, _, transient)| {
                (name, storage_error(error).is_transient(), transient)
            })
            .filter(|(_, actual, transient)| actual != transient)
            .map(|(name, _, transient)| format!("{name}: expected transient={transient}"))
            .collect();
        assert!(wrong.is_empty(), "wrongly ruled:\n{}", wrong.join("\n"));
    }

    #[test]
    fn the_sqlstate_is_the_code_of_a_database_error_and_nothing_else() {
        for (error, expected) in [
            (
                database(Some("23514"), ErrorKind::CheckViolation),
                Some("23514"),
            ),
            (database(Some("57P01"), ErrorKind::Other), Some("57P01")),
            (database(None, ErrorKind::Other), None),
            (sqlx::Error::PoolTimedOut, None),
            (sqlx::Error::Protocol("57P01".into()), None),
        ] {
            assert_eq!(storage_error(error).sqlstate(), expected);
        }
    }

    #[test]
    fn a_code_that_is_not_a_sqlstate_never_leaves_the_adapter() {
        // A driver's code is a string, so one that is not five alphanumerics
        // could carry anything; it is dropped rather than logged. The last two
        // each break one rule: five characters that are not all alphanumeric,
        // and alphanumerics that are not five characters.
        for code in ["op@example.com", "a@b.c", "ABCDEFGHIJ"] {
            let error = storage_error(database(Some(code), ErrorKind::Other));
            assert_eq!(error.sqlstate(), None, "code {code:?}");
            assert_eq!(error.class(), StorageFault::Query, "code {code:?}");
        }
    }

    #[test]
    fn no_text_of_the_drivers_error_crosses_the_port() {
        for (name, error, _, _) in every_error() {
            let crossed = storage_error(error);
            assert!(
                !format!("{crossed} {crossed:?}").contains("op@example.com"),
                "{name}"
            );
        }
    }

    #[test]
    fn a_record_marked_too_old_to_read_crosses_as_unreplayable_with_its_column() {
        for column in [
            "net_sessions.definition_snapshot",
            "session_events.payload for session.started",
            "session_events.payload for frequency.changed",
        ] {
            let marked = sqlx::Error::Decode(Box::new(UnreplayableLog { what: column }));
            assert_eq!(storage_error(marked), StorageError::Unreplayable { column });
        }
        assert!(!storage_error(sqlx::Error::Decode(boxed("bad"))).is_unreplayable());
    }

    #[test]
    fn an_unreachable_server_is_known_by_its_whole_code_and_a_constraint_by_its_kind() {
        use StorageFault as F;
        for (code, kind, class) in [
            (Some("08 lost"), ErrorKind::Other, F::Query),
            (Some("0A000"), ErrorKind::Other, F::Query),
            (Some("23000"), ErrorKind::Other, F::Query),
            (None, ErrorKind::UniqueViolation, F::Constraint),
            (
                Some("57P01"),
                ErrorKind::UniqueViolation,
                F::ServerUnavailable,
            ),
        ] {
            let error = storage_error(database(code, kind));
            assert_eq!(error.class(), class, "{code:?}");
        }
    }
}
