// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Deletes the avatar files belonging to erased accounts.
//!
//! Blob storage has no foreign keys, so a hard-deleted account row would leave
//! its uploaded image on the volume forever — the erased user's photo surviving
//! their erasure. Both erase paths route through here, and both delete every
//! file named for the erased id, whatever the row last named: the row can have
//! moved on to another extension, a blank value or an external URL while the
//! upload stayed on disk, and it can name a file the account does not own.

use netroll_domain::avatar::AvatarImageType;
use netroll_domain::ports::AvatarStore;
use uuid::Uuid;

/// Deletes every avatar file `owner` can have uploaded, one name per stored
/// extension, whatever the erased row last named.
///
/// A missing file is not an error at the store. A failed delete is logged
/// rather than propagated: the account row is already gone, so returning an
/// error here would only abort the rest of a sweep that is otherwise
/// succeeding. The leaked file becomes an operator cleanup item, visible in the
/// log.
pub async fn delete_owned_avatars(
    // `+ Send + Sync` is load-bearing: without it the returned future is not
    // `Send`, and neither the axum handler nor the spawned finalizer compiles.
    store: &(dyn AvatarStore + Send + Sync),
    owner: Uuid,
) {
    for image_type in AvatarImageType::all() {
        let file_name = format!("{owner}.{}", image_type.extension());
        if let Err(err) = store.delete(&file_name).await {
            // No account id: the row is erased, and re-emitting an identifier for a
            // just-erased account in a log line works against the erasure.
            tracing::warn!(error = %err, "avatar file for an erased account not removed");
        }
    }
}

/// Deletes every avatar file owned by each of a batch of erased accounts.
pub async fn delete_owned_avatars_for(store: &(dyn AvatarStore + Send + Sync), owners: &[Uuid]) {
    for owner in owners {
        delete_owned_avatars(store, *owner).await;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    use netroll_domain::ports::{AvatarStoreError, BoxFuture};

    use super::*;

    /// Records delete calls; `fail` makes every delete report an error.
    struct RecordingStore {
        deleted: Mutex<Vec<String>>,
        fail: bool,
    }

    impl RecordingStore {
        fn new(fail: bool) -> Self {
            Self {
                deleted: Mutex::new(Vec::new()),
                fail,
            }
        }

        fn deleted(&self) -> Vec<String> {
            self.deleted.lock().expect("lock").clone()
        }
    }

    impl AvatarStore for RecordingStore {
        fn put<'a>(
            &'a self,
            _file_name: &'a str,
            _bytes: &'a [u8],
        ) -> BoxFuture<'a, Result<(), AvatarStoreError>> {
            Box::pin(async { Ok(()) })
        }

        fn delete<'a>(&'a self, file_name: &'a str) -> BoxFuture<'a, Result<(), AvatarStoreError>> {
            Box::pin(async move {
                self.deleted
                    .lock()
                    .expect("lock")
                    .push(file_name.to_owned());
                if self.fail {
                    Err(AvatarStoreError("disk on fire".into()))
                } else {
                    Ok(())
                }
            })
        }
    }

    const OWNER: Uuid = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0001);
    const OTHER: Uuid = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0002);
    const THIRD: Uuid = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0003);
    const FOURTH: Uuid = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0004);

    /// Every name the upload can have written for `id`. Spelled out rather than
    /// derived from `AvatarImageType::all()`, so the oracle does not share the
    /// code's source of truth.
    fn owned_names(ids: &[Uuid]) -> BTreeSet<String> {
        ids.iter()
            .flat_map(|id| {
                ["png", "jpg", "webp", "gif"]
                    .into_iter()
                    .map(move |ext| format!("{id}.{ext}"))
            })
            .collect()
    }

    /// The distinct names a store was asked to delete. A set: how often and in
    /// what order a correct fix calls the store is its own business.
    fn attempted(store: &RecordingStore) -> BTreeSet<String> {
        store.deleted().into_iter().collect()
    }

    #[tokio::test]
    async fn on_access_erasure_deletes_every_owned_name_and_nothing_else() {
        let store = RecordingStore::new(false);
        delete_owned_avatars(&store, OWNER).await;
        assert_eq!(attempted(&store), owned_names(&[OWNER]));
    }

    #[tokio::test]
    async fn on_access_erasure_covers_every_image_type_the_domain_knows() {
        // The literal oracle above pins today's four names; this pins that a
        // type added to the enum is deleted too, not left to a stale list.
        let store = RecordingStore::new(false);
        delete_owned_avatars(&store, OWNER).await;
        let attempts = attempted(&store);
        for image_type in AvatarImageType::all() {
            let name = format!("{OWNER}.{}", image_type.extension());
            assert!(attempts.contains(&name), "{name} not attempted");
        }
    }

    #[tokio::test]
    async fn sweep_erasure_deletes_every_owned_name_of_every_erased_account() {
        let store = RecordingStore::new(false);
        delete_owned_avatars_for(&store, &[OWNER, OTHER, THIRD, FOURTH]).await;
        assert_eq!(
            attempted(&store),
            owned_names(&[OWNER, OTHER, THIRD, FOURTH])
        );
    }

    #[tokio::test]
    async fn sweep_erasure_keeps_attempting_every_owned_name_when_deletes_fail() {
        let store = RecordingStore::new(true);
        delete_owned_avatars_for(&store, &[OWNER, OTHER]).await;
        assert_eq!(attempted(&store), owned_names(&[OWNER, OTHER]));
    }
}
