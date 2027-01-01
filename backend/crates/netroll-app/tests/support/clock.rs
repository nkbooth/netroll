// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The test's own clock, and the wall clock the app reads by default.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, TimeDelta, Utc};
use netroll_domain::ports::Clock;

/// A clock that stands where the test puts it; clones share the time.
#[derive(Clone)]
pub struct FakeClock {
    millis: Arc<AtomicU64>,
}

impl FakeClock {
    /// A clock standing at `start`, in epoch milliseconds.
    pub fn new(start: u64) -> Self {
        Self {
            millis: Arc::new(AtomicU64::new(start)),
        }
    }

    /// Moves the clock to `millis`.
    pub fn set(&self, millis: u64) {
        self.millis.store(millis, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_epoch_millis(&self) -> u64 {
        self.millis.load(Ordering::SeqCst)
    }
}

/// The wall clock in epoch milliseconds, as the app's default clock reads it.
pub fn wall_now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as u64
}

/// The instant `days` after this test binary started, as the client sends it: RFC 3339, whole
/// seconds, `Z`. For a net that must still be upcoming whenever the suite runs.
pub fn days_from_now(days: i64) -> String {
    // Read once: nets given the same `days` must share a start, or a second passing between two
    // calls would decide their order.
    static STARTED: LazyLock<DateTime<Utc>> = LazyLock::new(|| {
        DateTime::from_timestamp_millis(wall_now_millis() as i64).expect("the wall clock in range")
    });
    (*STARTED + TimeDelta::days(days))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// `sent` as the API answers it: the same instant with a `+00:00` offset.
pub fn as_served(sent: &str) -> String {
    sent.replace('Z', "+00:00")
}
