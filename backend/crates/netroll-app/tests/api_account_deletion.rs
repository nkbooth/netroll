// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for account self-deletion and the undelete window: real
//! router, real Postgres, an injectable fake clock so undelete-in-window versus
//! finalize-past-window are driven by time rather than by sleeping. Asserts
//! status codes, cookie clearing, and account-id identity across undelete
//! versus the fresh id after finalize — never message prose.

mod support;

use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use netroll_adapters::avatar::FsAvatarStore;
use netroll_domain::deletion::DELETION_GRACE_MILLIS;
use netroll_domain::model::account::ProfileFields;
use netroll_domain::ports::Clock;
use serde_json::json;
use support::accounts::{record_consent, sign_in};
use support::app::{TestApp, test_app_configured};
use support::clock::FakeClock;
use support::http::{send_json, send_raw};
use tower::ServiceExt;
use uuid::Uuid;

/// A scratch avatar directory removed when the test app drops.
struct ScratchDir(PathBuf);

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// [`TestApp`] with the clock it runs on and its avatar directory.
struct DeletionApp {
    app: TestApp,
    clock: FakeClock,
    avatar_dir: ScratchDir,
}

impl Deref for DeletionApp {
    type Target = TestApp;

    fn deref(&self) -> &TestApp {
        &self.app
    }
}

impl DeletionApp {
    /// Files currently in the avatar directory, sorted for stable assertions.
    fn stored_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.avatar_dir.0)
            .expect("read avatar dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }
}

/// A minimal but genuine PNG header.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRpixels";

const START_MILLIS: u64 = 1_800_000_000_000;

async fn test_app() -> DeletionApp {
    let clock = FakeClock::new(START_MILLIS);
    let dir = std::env::temp_dir().join(format!("netroll-api-account-deletion-{}", Uuid::now_v7()));
    // `create_dir`, not `create_dir_all`: a directory another test already has
    // fails here, not in whichever test loses its files.
    std::fs::create_dir(&dir).expect("a scratch avatar dir of this test's own");
    let app = test_app_configured(|state| {
        let mut state = state.with_avatar_store(Arc::new(FsAvatarStore::new(dir.clone())));
        state.runtime.clock = Arc::new(clock.clone());
        state
    })
    .await;
    DeletionApp {
        app,
        clock,
        avatar_dir: ScratchDir(dir),
    }
}

const DELETE_URI: &str = "/api/accounts/me";

#[tokio::test]
async fn deleting_signs_out_everywhere_and_returns_204_with_a_cleared_cookie() {
    let app = test_app().await;
    let (cookie, _) = sign_in(&app, "op@example.com").await;

    let (status, headers, _) =
        send_raw(app.router(), "DELETE", DELETE_URI, None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .expect("delete clears the session cookie")
        .to_str()
        .expect("ascii");
    assert!(
        set_cookie.contains("Max-Age=0"),
        "the session cookie is cleared (got {set_cookie})"
    );

    // The session that authorized the delete is revoked.
    let (status, _) = send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the old session no longer authenticates"
    );
}

#[tokio::test]
async fn signing_back_in_within_the_window_restores_the_same_account() {
    let app = test_app().await;
    let (cookie, account) = sign_in(&app, "op@example.com").await;
    let original_id = account["id"].as_str().expect("id").to_owned();

    // Give the account distinguishing state.
    record_consent(&app, &cookie).await;
    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "w1aw" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send_raw(app.router(), "DELETE", DELETE_URI, None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Still inside the 15-minute window: sign back in → SAME account, intact.
    app.clock.set(START_MILLIS + DELETION_GRACE_MILLIS / 2);
    let (cookie_new, restored) = sign_in(&app, "op@example.com").await;
    assert_eq!(
        restored["id"].as_str(),
        Some(original_id.as_str()),
        "undelete restores the ORIGINAL account id"
    );
    assert_eq!(restored["callsign"], "W1AW", "callsign survives undelete");

    let (status, me) = send_json(
        app.router(),
        "GET",
        "/api/accounts/me",
        None,
        Some(&cookie_new),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["id"].as_str(), Some(original_id.as_str()));
    assert_eq!(me["callsign"], "W1AW");
}

#[tokio::test]
async fn signing_in_past_the_window_finalizes_and_mints_a_fresh_empty_account() {
    let app = test_app().await;
    let (cookie, account) = sign_in(&app, "op@example.com").await;
    let original_id = account["id"].as_str().expect("id").to_owned();

    record_consent(&app, &cookie).await;
    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/callsign",
        Some(json!({ "callsign": "w1aw" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send_raw(app.router(), "DELETE", DELETE_URI, None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Past the window: a stale soft-deleted row is finalized on access and a
    // fresh empty account is minted — the past-window account is never
    // resurrected.
    app.clock.set(START_MILLIS + DELETION_GRACE_MILLIS + 1);
    let (_, reborn) = sign_in(&app, "op@example.com").await;
    assert_ne!(
        reborn["id"].as_str(),
        Some(original_id.as_str()),
        "a past-window account is finalized, not resurrected"
    );
    assert!(
        reborn["callsign"].is_null(),
        "the fresh account carries no callsign"
    );
    assert!(
        reborn["displayName"].is_null(),
        "the fresh account has no profile"
    );
    assert_eq!(
        reborn["consentRequired"], true,
        "the fresh account has not consented"
    );
}

#[tokio::test]
async fn an_unauthenticated_delete_is_401_unauthenticated() {
    let app = test_app().await;
    let (status, problem) = send_json(app.router(), "DELETE", DELETE_URI, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(problem["type"], "/errors/unauthenticated");
}

#[tokio::test]
async fn a_plain_returning_user_sign_in_is_unaffected_by_finalize_on_access() {
    let app = test_app().await;
    let (_, first) = sign_in(&app, "op@example.com").await;
    let id = first["id"].as_str().expect("id").to_owned();

    // No deletion in play: a later sign-in reaches the SAME account, 201,
    // byte-for-byte the prior behavior (the finalize branch is inert).
    app.clock.set(START_MILLIS + 60_000);
    let (cookie, second) = sign_in(&app, "op@example.com").await;
    assert_eq!(
        second["id"].as_str(),
        Some(id.as_str()),
        "a returning user keeps the same account"
    );
    let (status, _) = send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
}

/// Signs `email` in and gives the account a stored avatar file named for
/// `file_owner` (itself, or another account), planted through the store and
/// the repository. Returns the cookie, the account id and the stored path.
async fn account_pointing_at(
    app: &DeletionApp,
    email: &str,
    file_owner: Option<Uuid>,
) -> (String, Uuid, String) {
    let (cookie, account) = sign_in(app, email).await;
    let id: Uuid = account["id"].as_str().expect("id").parse().expect("uuid");
    let owner = file_owner.unwrap_or(id);
    let file_name = format!("{owner}.png");
    app.state
        .runtime
        .avatar_store
        .put(&file_name, PNG)
        .await
        .expect("write avatar file");
    let path = format!("/avatars/{file_name}");
    let fields = ProfileFields {
        display_name: None,
        location: None,
        grid: None,
        avatar_url: Some(path.clone()),
    };
    app.state
        .identity
        .accounts
        .update_profile(id, &fields, app.clock.now_epoch_millis())
        .await
        .expect("plant avatar_url");
    (cookie, id, path)
}

/// Deletes the account behind `cookie`, winds past the grace window and signs
/// `email` in again, which finalizes the old row on access.
async fn erase_on_access(app: &DeletionApp, cookie: &str, email: &str) {
    let (status, _, _) = send_raw(app.router(), "DELETE", DELETE_URI, None, Some(cookie)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    app.clock.set(START_MILLIS + DELETION_GRACE_MILLIS + 1);
    sign_in(app, email).await;
}

#[tokio::test]
async fn finalizing_on_access_deletes_the_erased_accounts_own_uploaded_file() {
    let app = test_app().await;
    let (cookie, id, _) = account_pointing_at(&app, "op@example.com", None).await;
    assert_eq!(app.stored_files(), vec![format!("{id}.png")]);

    erase_on_access(&app, &cookie, "op@example.com").await;

    assert!(
        app.stored_files().is_empty(),
        "the erased account's photo goes with it"
    );
}

#[tokio::test]
async fn finalizing_on_access_never_deletes_a_file_another_account_owns() {
    let app = test_app().await;
    let (_, owner, owner_path) = account_pointing_at(&app, "owner@example.com", None).await;
    let (cookie, _, planted) = account_pointing_at(&app, "mallory@example.com", Some(owner)).await;
    assert_eq!(planted, owner_path);

    erase_on_access(&app, &cookie, "mallory@example.com").await;

    assert_eq!(app.stored_files(), vec![format!("{owner}.png")]);
}

/// Posts `bytes` as a multipart avatar upload, the way the profile page does.
async fn upload_avatar(app: &TestApp, cookie: &str, bytes: &[u8]) -> StatusCode {
    const BOUNDARY: &str = "netrollboundary";
    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"me.png\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: image/png\r\n\r\n");
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let request = Request::builder()
        .method("POST")
        .uri("/api/accounts/me/avatar")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .header(header::COOKIE, cookie)
        .body(Body::from(body))
        .expect("build multipart request");
    app.router()
        .oneshot(request)
        .await
        .expect("route request")
        .status()
}

/// Signs `email` in, consents and uploads `bytes` through the HTTP API, so the
/// file on disk is the one the real upload wrote. Returns the cookie and id.
async fn account_with_upload(app: &TestApp, email: &str, bytes: &[u8]) -> (String, Uuid) {
    let (cookie, account) = sign_in(app, email).await;
    let id: Uuid = account["id"].as_str().expect("id").parse().expect("uuid");
    record_consent(app, &cookie).await;
    assert_eq!(upload_avatar(app, &cookie, bytes).await, StatusCode::OK);
    (cookie, id)
}

/// Points the profile's avatar at `avatar_url` through the profile PUT, leaving
/// the uploaded file on disk unnamed by the row.
async fn repoint_avatar(app: &TestApp, cookie: &str, avatar_url: &str) {
    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(json!({ "avatarUrl": avatar_url })),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

fn read_stored(app: &DeletionApp, file_name: &str) -> Option<Vec<u8>> {
    std::fs::read(app.avatar_dir.0.join(file_name)).ok()
}

/// Distinct bytes per account, so a survivor is checked by content.
fn png_with(tag: &[u8]) -> Vec<u8> {
    let mut bytes = PNG.to_vec();
    bytes.extend_from_slice(tag);
    bytes
}

/// Uploads a photo for an erasee and a bystander, repoints the erasee's row at
/// `repointed` (`{id}` stands for the erasee's id), and returns both ids, the
/// erasee's cookie and the bystander's bytes.
async fn erasee_with_unnamed_upload(
    app: &DeletionApp,
    repointed: &str,
) -> (Uuid, String, Uuid, Vec<u8>) {
    let bystander_bytes = png_with(b"bystander");
    let (_, bystander) = account_with_upload(app, "bystander@example.com", &bystander_bytes).await;
    let (cookie, erasee) =
        account_with_upload(app, "erasee@example.com", &png_with(b"erasee")).await;
    assert_eq!(
        app.stored_files(),
        {
            let mut both = vec![format!("{bystander}.png"), format!("{erasee}.png")];
            both.sort();
            both
        },
        "both uploads are on disk"
    );
    repoint_avatar(
        app,
        &cookie,
        &repointed.replace("{id}", &erasee.to_string()),
    )
    .await;
    assert!(
        read_stored(app, &format!("{erasee}.png")).is_some(),
        "the repoint left the upload on disk, unnamed by the row"
    );
    (erasee, cookie, bystander, bystander_bytes)
}

fn assert_only_the_bystander_survives(app: &DeletionApp, bystander: Uuid, bystander_bytes: &[u8]) {
    assert_eq!(
        app.stored_files(),
        vec![format!("{bystander}.png")],
        "the erased account's upload goes, whatever its row last named"
    );
    assert_eq!(
        read_stored(app, &format!("{bystander}.png")).as_deref(),
        Some(bystander_bytes),
        "the bystander's photo is untouched byte for byte"
    );
}

#[tokio::test]
async fn finalizing_on_access_deletes_an_upload_after_the_avatar_was_cleared() {
    let app = test_app().await;
    let (_, cookie, bystander, bystander_bytes) = erasee_with_unnamed_upload(&app, "").await;

    erase_on_access(&app, &cookie, "erasee@example.com").await;

    assert_only_the_bystander_survives(&app, bystander, &bystander_bytes);
}

#[tokio::test]
async fn finalizing_on_access_deletes_an_upload_after_the_row_named_another_extension() {
    let app = test_app().await;
    let (_, cookie, bystander, bystander_bytes) =
        erasee_with_unnamed_upload(&app, "/avatars/{id}.gif").await;

    erase_on_access(&app, &cookie, "erasee@example.com").await;

    assert_only_the_bystander_survives(&app, bystander, &bystander_bytes);
}

#[tokio::test]
async fn finalizing_on_access_deletes_an_upload_after_the_row_named_an_external_url() {
    let app = test_app().await;
    let (_, cookie, bystander, bystander_bytes) =
        erasee_with_unnamed_upload(&app, "https://example.com/me.png").await;

    erase_on_access(&app, &cookie, "erasee@example.com").await;

    assert_only_the_bystander_survives(&app, bystander, &bystander_bytes);
}

/// The spawned finalizer's first tick fires at once; this waits for it to
/// erase every row in `erased` and finish its file deletes, or gives up after
/// 10 s.
async fn wait_for_sweep(app: &DeletionApp, erased: &[Uuid], bystander: Uuid) {
    let expected = vec![format!("{bystander}.png")];
    for _ in 0..200 {
        let mut rows_gone = true;
        for id in erased {
            rows_gone &= app
                .state
                .identity
                .accounts
                .find_by_id(*id)
                .await
                .expect("find query")
                .is_none();
        }
        if rows_gone && app.stored_files() == expected {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn the_finalizer_sweep_deletes_an_upload_the_row_no_longer_names() {
    let app = test_app().await;
    let (first, first_cookie, bystander, bystander_bytes) =
        erasee_with_unnamed_upload(&app, "/avatars/{id}.gif").await;
    // A second erasee in the same sweep, so a sweep that cleans up only part
    // of its batch is caught.
    let (second_cookie, second) =
        account_with_upload(&app, "second@example.com", &png_with(b"second")).await;
    repoint_avatar(&app, &second_cookie, "").await;
    assert!(
        read_stored(&app, &format!("{second}.png")).is_some(),
        "the repoint left the second upload on disk, unnamed by the row"
    );
    for cookie in [&first_cookie, &second_cookie] {
        let (status, _, _) = send_raw(app.router(), "DELETE", DELETE_URI, None, Some(cookie)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    app.clock.set(START_MILLIS + DELETION_GRACE_MILLIS + 1);

    netroll_app::finalizer::spawn_deletion_finalizer(
        app.state.identity.accounts.clone(),
        app.state.nets.net_definitions.clone(),
        app.state.runtime.clock.clone(),
        app.state.runtime.avatar_store.clone(),
    );
    wait_for_sweep(&app, &[first, second], bystander).await;

    for id in [first, second] {
        assert!(
            app.state
                .identity
                .accounts
                .find_by_id(id)
                .await
                .expect("find query")
                .is_none(),
            "the sweep erased the row"
        );
    }
    assert_only_the_bystander_survives(&app, bystander, &bystander_bytes);
}
