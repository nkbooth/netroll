// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The database half of the liveness probe.

use netroll_domain::ports::storage::{HealthStore, StorageFuture};
use sqlx::PgPool;

use super::fault::storage_error;

/// Answers whether the database is reachable through the shared pool.
#[derive(Clone)]
pub struct HealthRepo {
    pool: PgPool,
}

impl HealthRepo {
    /// Wraps the shared connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Round-trips a constant query, so a pool that cannot reach Postgres
    /// fails here rather than on the next real request.
    pub async fn ping(&self) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }
}

impl HealthStore for HealthRepo {
    fn ping(&self) -> StorageFuture<'_, ()> {
        Box::pin(async move { self.ping().await.map_err(storage_error) })
    }
}
