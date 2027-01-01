// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The background presence sweep: stall detection, resume, and auto-close.
//!
//! Each tick decides from every live session's denormalized control snapshot,
//! read in one indexed query rather than by folding logs, and the ephemeral
//! presence registry. A returning heartbeat resumes a stalled net by itself.

use std::sync::Arc;
use std::time::Duration;

use netroll_domain::fold::ControlState;
use netroll_domain::ports::Clock;
use netroll_domain::ports::live::{
    CloseOutcome, LiveSessionControl, NetSessionStore, ResumeOutcome, StallOutcome,
};
use netroll_domain::ports::storage::StorageError;

use crate::delivery::DeliveryService;
use crate::maintenance::{run_isolated, spawn_maintenance_loop};
use crate::ws::presence::SessionPresence;
use crate::ws::publisher::CommitPublisher;

/// How often the presence sweep ticks. Aligned with the 30s WS
/// keepalive — a finer cadence than the finalizer's 60s because the stall
/// threshold is ~90s, so at most one tick of lag before a dropped NCS is stalled.
pub const PRESENCE_MONITOR_TICK: Duration = Duration::from_secs(30);

/// The stall threshold in millis (resolves the open decision).
/// `90_000` = 3 × the 30s WS keepalive interval: the active NCS must have missed
/// THREE consecutive heartbeats before the net is declared stalled, so a single
/// dropped keepalive (a transient blip) never pauses a healthy net.
pub const STALL_THRESHOLD_MILLIS: u64 = 90_000;

/// The auto-close window in millis:
/// `900_000` = 15 minutes from the stall instant. A net abandoned this long with
/// no returned presence and no claim auto-closes and produces its summary.
pub const AUTO_CLOSE_MILLIS: u64 = 900_000;

/// The `loop` field of this sweep's failure lines, whole tick or one session.
const LOOP: &str = "presence-monitor";

/// Spawns the background presence sweep loop, mirroring
/// [`crate::finalizer::spawn_deletion_finalizer`]. Each tick runs one idempotent
/// [`run_presence_monitor_tick`] against the injected clock; a transient DB error
/// is logged (its loop and class — never PII) and the loop CONTINUES, self-healing
/// next tick. Killing the loop would leave nets stuck stalled or PII/summaries
/// unprocessed, so swallow-and-continue is the correct posture here. A tick that
/// panics is logged with its loop name and class `panicked`, and the loop goes on.
///
/// No general job runner is coming to absorb this loop, for the same reason as
/// [`crate::finalizer::spawn_deletion_finalizer`]. Outbound delivery, which
/// this sweep's auto-close branch spawns, used to be the exception — a close
/// write now plans its delivery legs inside its own transaction, so a tick
/// that dies right after close owes nothing it cannot pay; see
/// [`crate::delivery`] and [`crate::delivery_sweeper`].
pub fn spawn_session_presence_monitor(
    net_sessions: Arc<dyn NetSessionStore + Send + Sync>,
    publisher: CommitPublisher,
    session_presence: Arc<SessionPresence>,
    clock: Arc<dyn Clock + Send + Sync>,
    delivery: DeliveryService,
) {
    spawn_maintenance_loop(PRESENCE_MONITOR_TICK, move || {
        let (net_sessions, publisher, session_presence, clock, delivery) = (
            net_sessions.clone(),
            publisher.clone(),
            session_presence.clone(),
            clock.clone(),
            delivery.clone(),
        );
        run_isolated(LOOP, async move {
            if let Err(error) = run_presence_monitor_tick(
                net_sessions.as_ref(),
                &publisher,
                &session_presence,
                clock.now_epoch_millis(),
                STALL_THRESHOLD_MILLIS,
                AUTO_CLOSE_MILLIS,
                &delivery,
            )
            .await
            {
                crate::fault::log_loop_failure(LOOP, &error);
            }
        })
    });
}

/// Runs ONE idempotent presence sweep tick. Separated from the
/// spawn loop and parameterized on `now_millis` + the thresholds so an
/// integration test drives exactly one tick with a fake clock and a seeded
/// presence registry — no sleeps, no real 30s wait. For each live session
/// it stalls, resumes, or auto-closes per the denormalized control snapshot and
/// the presence registry, publishing each minted event post-commit through the
/// commit publisher.
///
/// A session whose write fails is logged by its id and the tick goes on: one
/// that failed every time would otherwise keep every session listed after it
/// from being served. A failed list read is the tick's own error, and so is a
/// session's transient fault: with the database out of reach, every session left
/// would wait out the pool's acquire timeout only to fail the same way.
pub async fn run_presence_monitor_tick(
    net_sessions: &(dyn NetSessionStore + Send + Sync),
    publisher: &CommitPublisher,
    session_presence: &SessionPresence,
    now_millis: u64,
    stall_threshold_millis: u64,
    auto_close_millis: u64,
    delivery: &DeliveryService,
) -> Result<(), StorageError> {
    let live = net_sessions.list_live_control_states().await?;
    for snapshot in live {
        let session_id = snapshot.session_id;
        let due = due_transition(
            session_presence,
            &snapshot,
            now_millis,
            stall_threshold_millis,
            auto_close_millis,
        );
        let served = match due {
            None => Ok(()),
            Some(Transition::Stall) => {
                stall_session(net_sessions, publisher, session_id, now_millis).await
            }
            Some(Transition::Resume) => {
                resume_session(net_sessions, publisher, session_id, now_millis).await
            }
            Some(Transition::AutoClose) => {
                auto_close_session(net_sessions, publisher, session_id, now_millis, delivery).await
            }
        };
        if let Err(error) = served {
            if error.is_transient() {
                return Err(error);
            }
            log_session_failure(session_id, &error);
        }
    }
    Ok(())
}

enum Transition {
    Stall,
    Resume,
    AutoClose,
}

fn due_transition(
    session_presence: &SessionPresence,
    snapshot: &LiveSessionControl,
    now_millis: u64,
    stall_threshold_millis: u64,
    auto_close_millis: u64,
) -> Option<Transition> {
    let stale = active_ncs_presence_is_stale(
        session_presence,
        snapshot,
        now_millis,
        stall_threshold_millis,
    );
    match snapshot.control_state {
        ControlState::Active => stale.then_some(Transition::Stall),
        // The active NCS's presence returned before auto-close.
        ControlState::Stalled if !stale => Some(Transition::Resume),
        ControlState::Stalled => snapshot
            .stalled_at_millis
            .filter(|stalled_at| now_millis.saturating_sub(*stalled_at) >= auto_close_millis)
            .map(|_| Transition::AutoClose),
    }
}

fn log_session_failure(session_id: uuid::Uuid, error: &StorageError) {
    tracing::error!(
        "loop" = LOOP,
        class = error.class().as_str(),
        sqlstate = error.sqlstate(),
        net_session_id = %session_id,
        "presence step failed for one session"
    );
}

/// Whether the active NCS's presence is stale (missed the stall threshold) — the
/// stall/resume predicate. A session with NO active NCS (an older row, or one
/// whose NCS account was deleted → the FK SET NULL) is treated as stale: nobody
/// is running the net, so it is stallable (the safe reading).
fn active_ncs_presence_is_stale(
    session_presence: &SessionPresence,
    snapshot: &LiveSessionControl,
    now_millis: u64,
    stall_threshold_millis: u64,
) -> bool {
    match snapshot.active_ncs_account_id {
        None => true,
        Some(active_ncs) => match session_presence.last_seen(snapshot.session_id, active_ncs) {
            None => true,
            Some(last_seen) => now_millis.saturating_sub(last_seen) > stall_threshold_millis,
        },
    }
}

/// Mints `ncs.stalled` for a session (idempotently) and publishes it.
async fn stall_session(
    net_sessions: &(dyn NetSessionStore + Send + Sync),
    publisher: &CommitPublisher,
    session_id: uuid::Uuid,
    now_millis: u64,
) -> Result<(), StorageError> {
    if let StallOutcome::Stalled(event) = net_sessions.stall(session_id, now_millis).await? {
        publisher
            .publish_commit(session_id, std::slice::from_ref(&event))
            .await;
        tracing::info!(net_session_id = %session_id, "net control stalled");
    }
    Ok(())
}

/// Mints `ncs.resumed` for a session (idempotently) and publishes it.
async fn resume_session(
    net_sessions: &(dyn NetSessionStore + Send + Sync),
    publisher: &CommitPublisher,
    session_id: uuid::Uuid,
    now_millis: u64,
) -> Result<(), StorageError> {
    if let ResumeOutcome::Resumed(event) = net_sessions.resume(session_id, now_millis).await? {
        publisher
            .publish_commit(session_id, std::slice::from_ref(&event))
            .await;
        tracing::info!(net_session_id = %session_id, "net control resumed");
    }
    Ok(())
}

/// Auto-closes an abandoned stalled session via the SHIPPED close write and
/// publishes the `session.closed` (system-originated, `actor_id = None`).
async fn auto_close_session(
    net_sessions: &(dyn NetSessionStore + Send + Sync),
    publisher: &CommitPublisher,
    session_id: uuid::Uuid,
    now_millis: u64,
    delivery: &DeliveryService,
) -> Result<(), StorageError> {
    if let CloseOutcome::Closed(event) = net_sessions.close(session_id, now_millis, None).await? {
        publisher
            .publish_commit(session_id, std::slice::from_ref(&event))
            .await;
        // The auto-close path delivers exactly like the manual close
        // — a net abandoned by its NCS still emails/POSTs its summary. Only on
        // CloseOutcome::Closed (a real close that appended an event); spawned and
        // never awaited, so a slow target cannot stall the sweep tick. The
        // stall/resume branches never deliver.
        delivery.spawn_for_closed_session(session_id);
        tracing::info!(net_session_id = %session_id, "abandoned net auto-closed");
    }
    Ok(())
}
