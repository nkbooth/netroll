// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The log lines a background loop fails with. A database's message can carry the
//! row it failed on, so each names only the class and the SQLSTATE.

use netroll_domain::ports::storage::StorageError;
use tokio::task::JoinError;

/// Logs one failed maintenance tick or delivery run: its loop name, its
/// class and its SQLSTATE, never the error's text.
pub fn log_loop_failure(loop_name: &'static str, error: &StorageError) {
    tracing::error!(
        "loop" = loop_name,
        class = error.class().as_str(),
        sqlstate = error.sqlstate(),
        "background task failed"
    );
}

/// Logs one background run that panicked or was cancelled, by its loop name;
/// the panic payload is never read.
pub fn log_loop_join_failure(loop_name: &'static str, error: &JoinError) {
    tracing::error!(
        "loop" = loop_name,
        class = join_failure(error),
        "background task did not finish"
    );
}

/// Names how a spawned task ended without reading its panic payload.
pub fn join_failure(error: &JoinError) -> &'static str {
    if error.is_panic() {
        "panicked"
    } else {
        "cancelled"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panicked_task_and_a_cancelled_one_are_named_apart() {
        let panicked = tokio::spawn(async { panic!("op@example.com") })
            .await
            .expect_err("the task panicked");
        let cancelled = {
            let handle = tokio::spawn(std::future::pending::<()>());
            handle.abort();
            handle.await.expect_err("the task was cancelled")
        };
        assert_eq!(join_failure(&panicked), "panicked");
        assert_eq!(join_failure(&cancelled), "cancelled");
    }
}
