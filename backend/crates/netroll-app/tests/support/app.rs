// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The app under test: a real router on a database of its own, with mail captured.

use std::sync::Arc;

use axum::Router;
use netroll_app::http::api_router;
use netroll_app::state::AppState;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

use super::mail::CapturingMailer;
use super::postgres::{TestDatabase, migrated_database};

/// One app on its own migrated database. A file that needs more state wraps it
/// and derefs to it, so the shared helpers still take the wrapper.
pub struct TestApp {
    /// Dropped with the app, so it must outlive every use of `pool`.
    pub database: TestDatabase,
    /// What [`TestApp::router`] is built on. A test may clone it to change one part.
    pub state: AppState,
    /// Every mail the app sent, unless `customize` replaced the state's mailer.
    pub mailer: Arc<CapturingMailer>,
    /// The pool the app itself runs on.
    pub pool: PgPool,
}

impl TestApp {
    /// An app whose pool is built from `options` and whose state passed
    /// through `customize` before anything used it.
    pub async fn build(
        options: PgPoolOptions,
        customize: impl FnOnce(AppState) -> AppState,
    ) -> Self {
        let database = migrated_database().await;
        let pool = options
            .connect_with(database.connect_options())
            .await
            .expect("connect to the test database");
        let mailer = Arc::new(CapturingMailer::default());
        let state = customize(AppState::new(
            pool.clone(),
            mailer.clone(),
            "http://localhost:5173".into(),
        ));
        Self {
            database,
            state,
            mailer,
            pool,
        }
    }

    /// A fresh API router on this app's state.
    pub fn router(&self) -> Router {
        api_router(self.state.clone())
    }
}

/// An app with default state.
pub async fn test_app() -> TestApp {
    test_app_configured(|state| state).await
}

/// An app whose state passed through `customize` before anything used it.
pub async fn test_app_configured(customize: impl FnOnce(AppState) -> AppState) -> TestApp {
    TestApp::build(PgPoolOptions::new(), customize).await
}
