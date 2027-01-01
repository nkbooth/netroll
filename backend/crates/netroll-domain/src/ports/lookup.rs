// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The callbook credentials an account has stored.

use uuid::Uuid;

use crate::ports::storage::StorageFuture;
use crate::qrz::SealedQrzCredentials;

/// Each account's sealed QRZ credentials. No plaintext crosses this port.
pub trait QrzCredentialStore {
    /// Replaces the account's sealed credentials.
    fn set<'a>(
        &'a self,
        account_id: Uuid,
        sealed: &'a SealedQrzCredentials,
    ) -> StorageFuture<'a, ()>;

    /// The account's sealed credentials, or `None` when it has none.
    fn get(&self, account_id: Uuid) -> StorageFuture<'_, Option<SealedQrzCredentials>>;

    /// Deletes the account's credentials. An account that has none is left as
    /// it is.
    fn delete(&self, account_id: Uuid) -> StorageFuture<'_, ()>;

    /// Whether the account has credentials stored.
    fn is_set(&self, account_id: Uuid) -> StorageFuture<'_, bool>;
}
