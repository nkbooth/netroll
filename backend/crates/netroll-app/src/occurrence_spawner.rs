// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The background task that materializes recurring occurrences into a horizon.
//!
//! Each tick calls the idempotent `spawn_due_occurrences`, which writes
//! `ON CONFLICT DO NOTHING` so re-running never duplicates a row. One-off
//! schedules and archived definitions are skipped.

use std::sync::Arc;
use std::time::Duration;

use netroll_domain::ports::Clock;
use netroll_domain::ports::nets::{MATERIALIZATION_HORIZON_MILLIS, ScheduleStore};

use crate::maintenance::{run_isolated, spawn_maintenance_loop};

/// How often the materializer sweeps. Coarser than the finalizer's 60 s: the
/// horizon is days wide, so an hourly tick keeps the rolling window fresh with
/// negligible lag while doing far less work.
const MATERIALIZER_TICK: Duration = Duration::from_secs(60 * 60);

/// The `loop` field of this sweep's failure line.
const LOOP: &str = "occurrence-materializer";

/// Spawns the background materialization loop. Each tick materializes recurring
/// occurrences across the rolling horizon, judged against the injected clock.
///
/// A transient DB error is logged (its loop and class — never definition
/// titles/geography) and the loop CONTINUES: the next tick reconciles,
/// and the `ON CONFLICT DO NOTHING` write makes a repeat harmless. This is the
/// finalizer's swallow-and-continue posture — killing the loop over a blip
/// would silently stop discovery look-ahead from advancing. A tick that panics
/// is logged with its loop name and class `panicked`, and the loop goes on.
///
/// No general job runner is coming to absorb this loop, for the same reason as
/// [`crate::finalizer::spawn_deletion_finalizer`]: warranted only by a
/// multi-replica deploy or a user-visible job loss, and a materialization tick
/// reconciled a tick late is a horizon nobody noticed.
pub fn spawn_occurrence_materializer(
    schedules: Arc<dyn ScheduleStore + Send + Sync>,
    clock: Arc<dyn Clock + Send + Sync>,
) {
    spawn_maintenance_loop(MATERIALIZER_TICK, move || {
        run_isolated(LOOP, materialize(schedules.clone(), clock.clone()))
    });
}

async fn materialize(
    schedules: Arc<dyn ScheduleStore + Send + Sync>,
    clock: Arc<dyn Clock + Send + Sync>,
) {
    match schedules
        .spawn_due_occurrences(clock.now_epoch_millis(), MATERIALIZATION_HORIZON_MILLIS)
        .await
    {
        Ok(n) if n > 0 => {
            tracing::info!(spawned = n, "recurring net occurrences materialized");
        }
        Ok(_) => {}
        Err(error) => crate::fault::log_loop_failure(LOOP, &error),
    }
}
