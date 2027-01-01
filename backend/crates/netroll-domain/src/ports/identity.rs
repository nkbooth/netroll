// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Accounts and the ways into them: sign-in links, email changes, browser
//! sessions and consent.

use uuid::Uuid;

use crate::audit::AuditEntry;
use crate::auth::{EmailChangeToken, MagicLinkToken, SessionState};
use crate::consent::ConsentRecord;
use crate::model::account::{Account, ProfileFields};
use crate::ports::storage::StorageFuture;

/// Accounts and the sign-in methods attached to them.
pub trait AccountStore {
    /// Looks up an account by its normalized email.
    fn find_by_email<'a>(&'a self, email: &'a str) -> StorageFuture<'a, Option<Account>>;

    /// Looks up an account by its normalized callsign.
    fn find_by_callsign<'a>(&'a self, callsign: &'a str) -> StorageFuture<'a, Option<Account>>;

    /// Looks up an account by id.
    fn find_by_id(&self, id: Uuid) -> StorageFuture<'_, Option<Account>>;

    /// Finds or creates the account for `email`, marks the email verified,
    /// attaches the magic-link method and cancels a pending deletion, as one
    /// write. Two racing first sign-ins reach the same account. Call it only
    /// once a consumed link has proven control of the email.
    fn create_verified_and_attach<'a>(
        &'a self,
        email: &'a str,
        now_millis: u64,
    ) -> StorageFuture<'a, Account>;

    /// Marks an existing account's email verified, attaches the magic-link
    /// method and cancels a pending deletion; the method is attached once
    /// however often this runs. The caller holds the proof of email control.
    fn verify_and_attach(&self, account_id: Uuid, now_millis: u64) -> StorageFuture<'_, ()>;

    /// Reserves `callsign`, already normalized, for the account and frees the
    /// one it held. One held by another account is an outcome and not an error.
    /// A missing account is a not-found error.
    fn set_callsign<'a>(
        &'a self,
        account_id: Uuid,
        callsign: &'a str,
        now_millis: u64,
    ) -> StorageFuture<'a, SetCallsignOutcome>;

    /// Replaces every profile field with `fields`, already validated: a `None`
    /// clears its field. A missing account is a not-found error.
    fn update_profile<'a>(
        &'a self,
        account_id: Uuid,
        fields: &'a ProfileFields,
        now_millis: u64,
    ) -> StorageFuture<'a, ()>;

    /// Puts the account into the pending-deletion window and revokes its live
    /// sessions, as one write with `audit`. A repeat moves nothing and writes
    /// no row. A missing account is a not-found error.
    fn soft_delete_audited(
        &self,
        account_id: Uuid,
        now_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, SoftDeleteOutcome>;

    /// Hard-deletes every pending account whose grace window has passed and
    /// returns their ids, so the caller can delete the files named for them. A
    /// disabled account is kept.
    fn finalize_deletions_erasing(
        &self,
        now_millis: u64,
        grace_millis: u64,
    ) -> StorageFuture<'_, Vec<Uuid>>;

    /// Hard-deletes one account if it is pending deletion and not disabled.
    /// Returns whether it was removed.
    fn finalize_account(&self, account_id: Uuid) -> StorageFuture<'_, bool>;

    /// Disables the account and revokes its live sessions, as one write with
    /// the audit row [`account_disabled`](crate::audit::account_disabled)
    /// builds for `admin`. A repeat moves nothing and still writes its row. A
    /// missing account is a not-found error.
    fn disable_audited<'a>(
        &'a self,
        account_id: Uuid,
        now_millis: u64,
        reason: Option<&'a str>,
        admin: Uuid,
    ) -> StorageFuture<'a, DisableOutcome>;

    /// Re-enables the account, as one write with the audit row
    /// [`account_reenabled`](crate::audit::account_reenabled) builds for
    /// `admin`; the only way out of a disable. It restores no session. A repeat
    /// still writes its row. A missing account is a not-found error.
    fn reenable_audited(
        &self,
        account_id: Uuid,
        now_millis: u64,
        admin: Uuid,
    ) -> StorageFuture<'_, ReenableOutcome>;

    /// Whether the account is disabled now. A missing account reads as not
    /// disabled.
    fn is_disabled(&self, account_id: Uuid) -> StorageFuture<'_, bool>;
}

/// Sign-in link tokens, held by hash.
pub trait MagicLinkStore {
    /// Records a freshly issued token for `email`, already normalized.
    fn issue<'a>(
        &'a self,
        email: &'a str,
        token_hash: [u8; 32],
        expires_at_millis: u64,
    ) -> StorageFuture<'a, ()>;

    /// Fetches a token for its verdict.
    fn find(&self, token_hash: [u8; 32]) -> StorageFuture<'_, Option<MagicLinkToken>>;

    /// Consumes a token and returns its email, or `None` when it was consumed,
    /// expired at `now_millis` or never existed. Of several concurrent calls
    /// one gets the email.
    fn consume(&self, token_hash: [u8; 32], now_millis: u64) -> StorageFuture<'_, Option<String>>;

    /// Deletes every token that expired more than `retention_millis` before
    /// `now_millis`. Returns how many.
    fn prune_expired(&self, now_millis: u64, retention_millis: u64) -> StorageFuture<'_, u64>;
}

/// Email-change confirmation tokens, held by hash.
pub trait EmailChangeStore {
    /// Records a freshly issued token that would move the account to
    /// `new_email`, already normalized.
    fn issue<'a>(
        &'a self,
        account_id: Uuid,
        new_email: &'a str,
        token_hash: [u8; 32],
        expires_at_millis: u64,
    ) -> StorageFuture<'a, ()>;

    /// Fetches a token for its verdict.
    fn find(&self, token_hash: [u8; 32]) -> StorageFuture<'_, Option<EmailChangeToken>>;

    /// Consumes the token, moves the account to its new, verified email and
    /// revokes the account's live sessions, as one write. An address another
    /// account holds leaves the token unconsumed, so the user can try again. A
    /// deleted account's tokens go with it, so they are not consumable; a live
    /// token that still finds no account is a not-found error and stays unconsumed.
    fn confirm(
        &self,
        token_hash: [u8; 32],
        now_millis: u64,
    ) -> StorageFuture<'_, ConfirmEmailChangeOutcome>;

    /// Deletes every token that expired more than `retention_millis` before
    /// `now_millis`. Returns how many.
    fn prune_expired(&self, now_millis: u64, retention_millis: u64) -> StorageFuture<'_, u64>;
}

/// Signed-in browser sessions, held by token hash.
pub trait SignInSessionStore {
    /// Records a new session, as one write with `audit`.
    fn insert_audited(
        &self,
        account_id: Uuid,
        token_hash: [u8; 32],
        now_millis: u64,
        absolute_expires_at_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, ()>;

    /// Fetches a session by token hash, revoked and expired ones too: judging
    /// them is the domain's job.
    fn find(&self, token_hash: [u8; 32]) -> StorageFuture<'_, Option<SessionRow>>;

    /// Revokes a session, as one write with `audit`. Returns whether this call
    /// revoked it; a repeat is `false` and writes no row.
    fn revoke_audited(
        &self,
        token_hash: [u8; 32],
        audited_at_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, bool>;

    /// Moves the session's idle clock to `now_millis`.
    fn touch(&self, token_hash: [u8; 32], now_millis: u64) -> StorageFuture<'_, ()>;

    /// Deletes every session revoked, or past its absolute expiry, more than
    /// `retention_millis` before `now_millis`. Returns how many. An idle
    /// session is kept, because the idle window is a policy judged per request.
    fn prune_dead(&self, now_millis: u64, retention_millis: u64) -> StorageFuture<'_, u64>;
}

/// Which terms each account accepted, and when.
pub trait ConsentStore {
    /// Records one acceptance. Returns whether this call recorded it: a repeat
    /// is `false` and keeps the first timestamp.
    fn record<'a>(&'a self, account_id: Uuid, record: &'a ConsentRecord)
    -> StorageFuture<'a, bool>;

    /// Every terms version the account has accepted.
    fn consented_versions(&self, account_id: Uuid) -> StorageFuture<'_, Vec<String>>;
}

/// Result of attempting to reserve/change a callsign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetCallsignOutcome {
    /// The callsign is now held by the requesting account.
    Reserved,
    /// Another account already holds this (normalized) callsign.
    Taken,
}

/// Outcome of an [`AccountStore::soft_delete_audited`] call. The handler treats both as a
/// successful 204 (idempotent DELETE); the distinction exists so a future
/// audit line can tell a real deletion from a repeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoftDeleteOutcome {
    /// The account was newly marked pending-deletion by this call.
    Deleted,
    /// The account was already pending; this call left `deleted_at` unmoved.
    AlreadyPending,
}

/// Outcome of an [`AccountStore::disable_audited`] call. The handler treats
/// both as a successful disable (idempotent); the distinction lets the audit
/// line tell a real disable from a repeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisableOutcome {
    /// The account was newly disabled by this call.
    Disabled,
    /// The account was already disabled; this call left `disabled_at` unmoved.
    AlreadyDisabled,
}

/// Outcome of an [`AccountStore::reenable_audited`] call. Both are a
/// successful re-enable (idempotent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReenableOutcome {
    /// The account was disabled and is now live again.
    Reenabled,
    /// The account was already live; this call cleared nothing.
    AlreadyEnabled,
}

/// Result of attempting to confirm (consume) an email-change token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmEmailChangeOutcome {
    /// The account's email was swapped to `new_email`, re-verified, and all
    /// of its sessions revoked.
    Changed {
        /// The account whose identifying email changed.
        account_id: Uuid,
        /// The address the account held immediately before this swap (read
        /// inside the same transaction as the swap, so a sibling pending
        /// token for the same account being confirmed concurrently can
        /// never make this stale — the courtesy notice always names the
        /// address truly replaced by THIS confirm).
        old_email: String,
        /// The address the account now identifies by.
        new_email: String,
    },
    /// The target address is already held by another account — the whole
    /// transaction rolled back (email unchanged, token still unconsumed).
    EmailTaken,
    /// The token was already consumed, expired at the injected `now`, or
    /// never existed — nothing was written.
    NotConsumable,
}

/// A stored session: who it authenticates plus the domain's view of its
/// lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    /// The authenticated account.
    pub account_id: Uuid,
    /// Lifecycle fields the domain verdict consumes.
    pub state: SessionState,
}
