// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The loop every maintenance sweep runs on: one tick at a time, each piece of
//! work in a task of its own, so a panic costs that piece and not the loop.

use std::future::Future;
use std::time::Duration;

use crate::fault;

/// Runs `tick` now and then every `period`, for the life of the process.
///
/// Each tick is awaited before the next one starts, so a sweep that outlasts
/// its period never runs beside itself. `tick` itself runs on the loop's own
/// task, where a panic would end the loop, so it must only build and await
/// [`run_isolated`] calls: everything that can panic goes inside them.
///
/// The loop is not on the shutdown tracker, or a drain would wait for a sweep.
pub fn spawn_maintenance_loop<Tick, Run>(period: Duration, mut tick: Tick)
where
    Tick: FnMut() -> Run + Send + 'static,
    Run: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(period);
        loop {
            ticker.tick().await;
            tick().await;
        }
    });
}

/// Runs `work` as its own task and waits for it. A panic in it is logged under
/// `loop_name`, without its payload, and goes no further.
pub async fn run_isolated<Work>(loop_name: &'static str, work: Work)
where
    Work: Future<Output = ()> + Send + 'static,
{
    if let Err(error) = tokio::spawn(work).await {
        fault::log_loop_join_failure(loop_name, &error);
    }
}
