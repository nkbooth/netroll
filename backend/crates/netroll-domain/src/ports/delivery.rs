// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The durable legs of a closed session's summary.

use uuid::Uuid;

use crate::ports::storage::StorageFuture;

/// The durable legs of each closed session's summary. A leg is claimed under a
/// lease, and a write that must hold the lease changes nothing once it is lost.
pub trait DeliveryJobStore {
    /// The sessions with a leg that is due and unclaimed, oldest debt first, at
    /// most `limit`.
    fn due_sessions(&self, now_millis: u64, limit: i64) -> StorageFuture<'_, Vec<Uuid>>;

    /// Claims every due, unclaimed leg of one session until `lease_millis`
    /// after `now_millis`. Each claim counts as an attempt.
    fn claim_session(
        &self,
        session_id: Uuid,
        now_millis: u64,
        lease_millis: u64,
    ) -> StorageFuture<'_, Vec<DeliveryJob>>;

    /// Every pending leg that is claimed, whatever its lease says. Only safe at
    /// boot, when no attempt of this process can be running.
    fn claimed(&self, limit: i64) -> StorageFuture<'_, Vec<DeliveryJob>>;

    /// Every pending leg whose lease has passed: its attempt died in flight.
    fn interrupted(&self, now_millis: u64, limit: i64) -> StorageFuture<'_, Vec<DeliveryJob>>;

    /// Records that the leg's request is about to leave. Called before the
    /// send, so a process that dies in between is read as having sent it.
    fn mark_request_sent(
        &self,
        id: Uuid,
        now_millis: u64,
        lease_until_millis: u64,
    ) -> StorageFuture<'_, ()>;

    /// Settles a leg if the caller still holds its lease. Returns the legs
    /// changed; `0` means the lease was lost and the result must not be
    /// reported.
    fn mark_terminal(
        &self,
        id: Uuid,
        state: TerminalState,
        now_millis: u64,
        lease_until_millis: u64,
    ) -> StorageFuture<'_, u64>;

    /// Releases a leg and sets its next attempt, if the caller still holds its
    /// lease. Returns the legs changed.
    fn reschedule(
        &self,
        id: Uuid,
        next_attempt_at_millis: u64,
        lease_until_millis: u64,
    ) -> StorageFuture<'_, u64>;

    /// Settles every pending leg of the session as skipped. Returns how many.
    fn skip_session(&self, session_id: Uuid, now_millis: u64) -> StorageFuture<'_, u64>;

    /// Deletes every leg settled more than `retention_millis` before
    /// `now_millis`. Returns how many. A pending leg is never deleted.
    fn prune_terminal(&self, now_millis: u64, retention_millis: u64) -> StorageFuture<'_, u64>;
}

/// The `destination` value of an email leg; `target` carries the address.
pub const DESTINATION_EMAIL: &str = "email";

/// The `destination` value of the signed-webhook leg; `target` is `''`.
pub const DESTINATION_WEBHOOK: &str = "webhook";

/// The `destination` value of the Discord-announcement leg; `target` is `''`.
pub const DESTINATION_DISCORD: &str = "discord";

/// The three ways a leg leaves `pending`. There is no `Pending` member on
/// purpose: a caller cannot hand [`DeliveryJobStore::mark_terminal`] a state that
/// is not terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalState {
    /// The leg was sent: a 2xx, or the mailer returned `Ok`.
    Succeeded,
    /// The leg will never be sent: a permanent refusal, an exhausted attempt
    /// budget, or an interrupted attempt whose outcome cannot be known and
    /// must not be repeated.
    Failed,
    /// The leg was deliberately not sent: its target was cleared between the
    /// plan and the send, or its session's log can never be folded.
    Skipped,
}

impl TerminalState {
    /// The stored `state` column value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

/// One claimed (or interrupted) leg, as the executor needs it. Never carries a
/// state or a timestamp: a row this struct describes is `pending` by
/// construction of the queries that return it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryJob {
    /// The leg's own UUIDv7 id.
    pub id: Uuid,
    /// The closed session whose summary this leg delivers.
    pub session_id: Uuid,
    /// One of the `DESTINATION_*` values.
    pub destination: String,
    /// The email address for an email leg; `''` for the other two.
    pub target: String,
    /// How many claims this leg has had, INCLUDING the one that returned it.
    pub attempts: i32,
    /// Whether a request was actually DISPATCHED during the claim in flight.
    ///
    /// `attempts` is burned at claim, so it cannot answer this: everything
    /// between the claim and `egress.send` can fail without the destination
    /// seeing anything. Every claim resets the underlying column, so this
    /// always describes the current attempt and never an earlier one. It is
    /// what lets recovery separate a genuinely ambiguous in-flight send from a
    /// claim that never left the process.
    pub request_sent: bool,
    /// The lease this row was carrying when it was read — the claim's identity.
    ///
    /// Passed back to every write that settles the leg so a run whose send
    /// outlived its lease cannot move a row a NEWER claim already owns. The
    /// row's `claimed_until` is unique per claim in practice because each claim
    /// stamps `now + lease` at its own instant, and a claim can only happen
    /// once the previous lease was released.
    pub lease_until_millis: u64,
}
