// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for avatar upload/removal and the public app-config
//! read: real router, real Postgres (a database of its own), real filesystem store
//! over a scratch directory. Asserts status codes, problem+json `type` slugs,
//! stored bytes, and profile effects — never message prose (house TDD
//! rule).

mod support;

use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use netroll_adapters::avatar::FsAvatarStore;
use netroll_app::config::resolve_app_config;
use netroll_app::http::api_router;
use netroll_app::http::avatar::UnavailableAvatarStore;
use netroll_app::security_headers::with_security_headers;
use netroll_app::r#static::avatar_router;
use netroll_domain::model::account::ProfileFields;
use serde_json::{Value, json};
use support::accounts::sign_in_consent;
use support::app::{TestApp, test_app_configured};
use support::http::send_json;
use support::security_headers::assert_security_headers;
use tower::ServiceExt;

/// A scratch avatar directory removed when the test app drops.
struct ScratchDir(PathBuf);

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// [`TestApp`] with its avatar directory.
struct AvatarApp {
    app: TestApp,
    avatar_dir: ScratchDir,
}

impl Deref for AvatarApp {
    type Target = TestApp;

    fn deref(&self) -> &TestApp {
        &self.app
    }
}

impl AvatarApp {
    /// The same app with the FAIL-CLOSED default store swapped back in, for the
    /// "no store configured" posture.
    fn router_without_store(&self) -> Router {
        api_router(
            self.state
                .clone()
                .with_avatar_store(Arc::new(UnavailableAvatarStore)),
        )
    }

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

    fn read_stored(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.avatar_dir.0.join(name)).expect("stored avatar readable")
    }
}

/// Builds the app with an avatar store over a fresh scratch directory, plus the
/// public app-config the analytics/donation test asserts on.
async fn test_app_with(app_config_env: (Option<&str>, Option<&str>, Option<&str>)) -> AvatarApp {
    let dir = std::env::temp_dir().join(format!("netroll-api-avatar-{}", uuid::Uuid::now_v7()));
    // `create_dir`, not `create_dir_all`: a directory another test already has
    // fails here, not in whichever test loses its files.
    std::fs::create_dir(&dir).expect("a scratch avatar dir of this test's own");

    let (plausible, script_host, kofi) = app_config_env;
    let app = test_app_configured(|state| {
        state
            .with_avatar_store(Arc::new(FsAvatarStore::new(dir.clone())))
            .with_app_config(resolve_app_config(
                plausible.map(str::to_owned),
                script_host.map(str::to_owned),
                kofi.map(str::to_owned),
            ))
    })
    .await;
    AvatarApp {
        app,
        avatar_dir: ScratchDir(dir),
    }
}

async fn test_app() -> AvatarApp {
    test_app_with((None, None, None)).await
}

/// Posts `bytes` as a multipart file part named `file`.
async fn upload_avatar(
    router: Router,
    cookie: &str,
    file_name: &str,
    content_type: &str,
    bytes: &[u8],
) -> (StatusCode, Value) {
    const BOUNDARY: &str = "netrollboundary";
    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(format!("Content-Type: {content_type}\r\n\r\n").as_bytes());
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

    let response = router.oneshot(request).await.expect("route request");
    let status = response.status();
    let raw = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("read body");
    let json = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&raw).expect("body is JSON")
    };
    (status, json)
}

/// A minimal but genuine PNG header.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRpixels";
/// A minimal but genuine JPEG header.
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];

#[tokio::test]
async fn uploading_an_avatar_stores_the_bytes_and_points_the_profile_at_them() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let (status, body) = upload_avatar(app.router(), &cookie, "me.png", "image/png", PNG).await;

    assert_eq!(status, StatusCode::OK);
    let avatar_url = body["avatarUrl"].as_str().expect("avatarUrl in response");
    assert!(
        avatar_url.starts_with("/avatars/"),
        "same-origin path, got {avatar_url}"
    );
    assert!(avatar_url.ends_with(".png"));

    // The bytes really landed, under the name the response advertises.
    let file_name = avatar_url.trim_start_matches("/avatars/");
    assert_eq!(app.read_stored(file_name), PNG);

    // And /me agrees, so a reload shows the same avatar.
    let (status, me) =
        send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["avatarUrl"].as_str(), Some(avatar_url));
}

#[tokio::test]
async fn a_stored_avatar_is_served_as_an_image_with_both_security_headers() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;
    let router = with_security_headers(app.router().merge(avatar_router(&app.avatar_dir.0)));
    let (status, body) = upload_avatar(router.clone(), &cookie, "me.png", "image/png", PNG).await;
    assert_eq!(status, StatusCode::OK);
    let avatar_url = body["avatarUrl"].as_str().expect("avatarUrl in response");

    let request = Request::get(avatar_url)
        .body(Body::empty())
        .expect("build request");
    let response = router.oneshot(request).await.expect("route request");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/png"
    );
    assert_security_headers(response.headers(), "a stored avatar");
    let served = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("read body");
    assert_eq!(served, PNG, "the file served is the one uploaded");
}

#[tokio::test]
async fn the_stored_extension_follows_the_sniffed_bytes_not_the_claimed_name() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    // JPEG bytes uploaded as "portrait.png" with a lying Content-Type.
    let (status, body) =
        upload_avatar(app.router(), &cookie, "portrait.png", "image/png", JPEG).await;

    assert_eq!(status, StatusCode::OK);
    assert!(
        body["avatarUrl"]
            .as_str()
            .expect("avatarUrl")
            .ends_with(".jpg"),
        "sniffed type wins over the claimed name"
    );
}

#[tokio::test]
async fn re_uploading_a_different_type_replaces_the_file_and_leaves_no_orphan() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    upload_avatar(app.router(), &cookie, "me.png", "image/png", PNG).await;
    assert_eq!(app.stored_files().len(), 1);

    let (status, body) = upload_avatar(app.router(), &cookie, "me.jpg", "image/jpeg", JPEG).await;
    assert_eq!(status, StatusCode::OK);

    // The .png from the first upload must be gone: a different sniffed type
    // means a different filename, so without cleanup it would linger forever.
    let files = app.stored_files();
    assert_eq!(files.len(), 1, "exactly one avatar on disk, got {files:?}");
    assert!(files[0].ends_with(".jpg"), "got {files:?}");
    assert_eq!(
        body["avatarUrl"].as_str().map(|u| u.ends_with(".jpg")),
        Some(true)
    );
}

#[tokio::test]
async fn a_non_image_upload_is_refused_with_its_own_problem_slug() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    // The stored-XSS case: an HTML document with an image filename and type.
    let (status, body) = upload_avatar(
        app.router(),
        &cookie,
        "me.png",
        "image/png",
        b"<!doctype html><script>alert(1)</script>",
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["type"].as_str(), Some("/errors/avatar-invalid"));
    // Nothing was written for a rejected upload.
    assert!(app.stored_files().is_empty());
}

#[tokio::test]
async fn an_oversize_upload_is_refused_before_it_is_stored() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let mut oversize = PNG.to_vec();
    oversize.resize(netroll_domain::avatar::MAX_AVATAR_BYTES + 1, 0);
    let (status, body) =
        upload_avatar(app.router(), &cookie, "big.png", "image/png", &oversize).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["type"].as_str(), Some("/errors/avatar-invalid"));
    assert!(app.stored_files().is_empty());
}

#[tokio::test]
async fn an_upload_without_a_session_is_unauthenticated_and_stores_nothing() {
    let app = test_app().await;

    let (status, _) = upload_avatar(
        app.router(),
        "netroll_session=nope",
        "me.png",
        "image/png",
        PNG,
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(app.stored_files().is_empty());
}

#[tokio::test]
async fn deleting_an_uploaded_avatar_removes_the_file_and_clears_the_profile() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;
    upload_avatar(app.router(), &cookie, "me.png", "image/png", PNG).await;

    let (status, body) = send_json(
        app.router(),
        "DELETE",
        "/api/accounts/me/avatar",
        None,
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(body["avatarUrl"].is_null(), "falls back to Gravatar");
    assert!(app.stored_files().is_empty());
    // The Gravatar URL is always present, so the UI still has something to show.
    assert!(body["gravatarUrl"].as_str().is_some());
}

#[tokio::test]
async fn deleting_leaves_an_externally_hosted_avatar_url_alone() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;
    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(json!({ "avatarUrl": "https://example.com/me.png" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = send_json(
        app.router(),
        "DELETE",
        "/api/accounts/me/avatar",
        None,
        Some(&cookie),
    )
    .await;

    // There is no file of ours to delete, and silently blanking an operator's
    // own URL would be a surprise.
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["avatarUrl"].as_str(),
        Some("https://example.com/me.png")
    );
}

#[tokio::test]
async fn saving_the_profile_after_an_upload_keeps_the_stored_avatar_path() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;
    let (_, uploaded) = upload_avatar(app.router(), &cookie, "me.png", "image/png", PNG).await;
    let stored_path = uploaded["avatarUrl"]
        .as_str()
        .expect("avatarUrl")
        .to_owned();

    // The client round-trips whatever it holds on the next profile save. If the
    // profile validator rejected our own path, "save display name" would 422
    // for every account with an uploaded avatar.
    let (status, body) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(json!({ "displayName": "Maria", "avatarUrl": stored_path })),
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["avatarUrl"].as_str(), Some(stored_path.as_str()));
    assert_eq!(body["displayName"].as_str(), Some("Maria"));
}

#[tokio::test]
async fn a_crafted_traversal_path_is_still_refused_by_the_profile_validator() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let (status, body) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(json!({ "avatarUrl": "/avatars/../../etc/passwd" })),
        Some(&cookie),
    )
    .await;

    // The profile validator's own slug/status (`ApiError::Validation`), not the
    // avatar-specific one: this never reached the upload path at all.
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["type"].as_str(), Some("/errors/validation"));
}

#[tokio::test]
async fn upload_reports_unavailable_when_no_store_is_installed() {
    // The fail-closed default (no `with_avatar_store`): the instance still
    // serves everything else, and upload says "not configured here" rather
    // than pretending to save a file.
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;

    let (status, body) = upload_avatar(
        app.router_without_store(),
        &cookie,
        "me.png",
        "image/png",
        PNG,
    )
    .await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body["type"].as_str(),
        Some("/errors/avatar-storage-unavailable")
    );
}

#[tokio::test]
async fn app_config_reports_nothing_configured_by_default() {
    let app = test_app().await;

    let (status, body) = send_json(app.router(), "GET", "/api/app-config", None, None).await;

    // The default posture for every self-hoster: no analytics, no donation link.
    assert_eq!(status, StatusCode::OK);
    assert!(body["plausibleDomain"].is_null());
    assert!(body["plausibleScriptHost"].is_null());
    assert!(body["kofiUsername"].is_null());
}

#[tokio::test]
async fn app_config_is_public_and_reports_the_configured_integrations() {
    let app = test_app_with((
        Some("netroll.radio"),
        Some("https://analytics.example"),
        Some("n1cck"),
    ))
    .await;

    // No cookie: every visitor reads this on first paint.
    let (status, body) = send_json(app.router(), "GET", "/api/app-config", None, None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["plausibleDomain"].as_str(), Some("netroll.radio"));
    assert_eq!(
        body["plausibleScriptHost"].as_str(),
        Some("https://analytics.example")
    );
    assert_eq!(body["kofiUsername"].as_str(), Some("n1cck"));
}

/// The signed-in account's id, read from `GET /api/accounts/me`.
async fn own_account_id(app: &TestApp, cookie: &str) -> uuid::Uuid {
    let (status, me) = send_json(app.router(), "GET", "/api/accounts/me", None, Some(cookie)).await;
    assert_eq!(status, StatusCode::OK);
    me["id"]
        .as_str()
        .expect("id in /me")
        .parse()
        .expect("id is a UUID")
}

/// Points `account`'s row at `avatar_url` through the repository, past the
/// profile validator: it stands in for a row written before ownership was
/// checked, which the HTTP route can no longer produce.
async fn plant_avatar_url(app: &TestApp, account: uuid::Uuid, avatar_url: &str) {
    let fields = ProfileFields {
        display_name: None,
        location: None,
        grid: None,
        avatar_url: Some(avatar_url.to_owned()),
    };
    let now = app.state.runtime.clock.now_epoch_millis();
    app.state
        .identity
        .accounts
        .update_profile(account, &fields, now)
        .await
        .expect("plant avatar_url");
}

/// Account A with an uploaded PNG: returns A's cookie and stored path.
async fn owner_with_an_upload(app: &TestApp) -> (String, String) {
    let cookie = sign_in_consent(app, "owner@example.com").await;
    let (status, body) = upload_avatar(app.router(), &cookie, "me.png", "image/png", PNG).await;
    assert_eq!(status, StatusCode::OK);
    let path = body["avatarUrl"].as_str().expect("avatarUrl").to_owned();
    (cookie, path)
}

fn file_name_of(stored_path: &str) -> String {
    stored_path
        .strip_prefix("/avatars/")
        .expect("a stored path")
        .to_owned()
}

#[tokio::test]
async fn a_profile_save_naming_another_accounts_upload_is_refused_and_writes_nothing() {
    let app = test_app().await;
    let (owner_cookie, owner_path) = owner_with_an_upload(&app).await;
    let cookie = sign_in_consent(&app, "mallory@example.com").await;
    let (status, _) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(json!({
            "displayName": "Bea",
            "location": "Boston",
            "grid": "FN42",
            "avatarUrl": "https://example.com/bea.png"
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, before) = send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;

    // As sent, and padded: the client's value is trimmed before it is stored,
    // so the refusal must judge the trimmed value too.
    for avatar_url in [owner_path.clone(), format!("  {owner_path} ")] {
        let (status, body) = send_json(
            app.router(),
            "PUT",
            "/api/accounts/me/profile",
            Some(json!({ "displayName": "Mallory", "avatarUrl": avatar_url })),
            Some(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{avatar_url:?}");
        assert_eq!(body["type"].as_str(), Some("/errors/validation"));
    }

    // Nothing was written: not the avatar, and not the field sent beside it.
    let (_, after) = send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert_eq!(after, before);
    // The owner keeps both the reference and the file.
    let (_, owner_me) = send_json(
        app.router(),
        "GET",
        "/api/accounts/me",
        None,
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(owner_me["avatarUrl"].as_str(), Some(owner_path.as_str()));
    assert_eq!(app.read_stored(&file_name_of(&owner_path)), PNG);
}

#[tokio::test]
async fn a_blank_avatar_url_clears_an_uploaded_avatar() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;
    upload_avatar(app.router(), &cookie, "me.png", "image/png", PNG).await;

    let (status, body) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(json!({ "avatarUrl": "  " })),
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(body["avatarUrl"].is_null(), "blank clears the reference");
}

#[tokio::test]
async fn removing_an_avatar_never_deletes_a_file_another_account_owns() {
    let app = test_app().await;
    let (owner_cookie, owner_path) = owner_with_an_upload(&app).await;
    let cookie = sign_in_consent(&app, "mallory@example.com").await;
    let mallory = own_account_id(&app, &cookie).await;
    plant_avatar_url(&app, mallory, &owner_path).await;

    let (status, body) = send_json(
        app.router(),
        "DELETE",
        "/api/accounts/me/avatar",
        None,
        Some(&cookie),
    )
    .await;

    // The owner's file and reference survive.
    assert_eq!(app.stored_files(), vec![file_name_of(&owner_path)]);
    assert_eq!(app.read_stored(&file_name_of(&owner_path)), PNG);
    let (_, owner_me) = send_json(
        app.router(),
        "GET",
        "/api/accounts/me",
        None,
        Some(&owner_cookie),
    )
    .await;
    assert_eq!(owner_me["avatarUrl"].as_str(), Some(owner_path.as_str()));
    // The caller's foreign reference is cleared, so they fall back to Gravatar.
    assert_eq!(status, StatusCode::OK);
    assert!(body["avatarUrl"].is_null());
    let (_, me) = send_json(app.router(), "GET", "/api/accounts/me", None, Some(&cookie)).await;
    assert!(me["avatarUrl"].is_null());
}

#[tokio::test]
async fn uploading_over_a_foreign_reference_leaves_the_other_accounts_file() {
    let app = test_app().await;
    let (_, owner_path) = owner_with_an_upload(&app).await;
    let cookie = sign_in_consent(&app, "mallory@example.com").await;
    let mallory = own_account_id(&app, &cookie).await;
    plant_avatar_url(&app, mallory, &owner_path).await;

    let (status, body) = upload_avatar(app.router(), &cookie, "me.jpg", "image/jpeg", JPEG).await;

    assert_eq!(status, StatusCode::OK);
    let own_path = format!("/avatars/{mallory}.jpg");
    assert_eq!(body["avatarUrl"].as_str(), Some(own_path.as_str()));
    let mut expected = vec![file_name_of(&owner_path), file_name_of(&own_path)];
    expected.sort();
    assert_eq!(app.stored_files(), expected);
    assert_eq!(app.read_stored(&file_name_of(&owner_path)), PNG);
    assert_eq!(app.read_stored(&file_name_of(&own_path)), JPEG);
}

#[tokio::test]
async fn a_padded_save_of_the_callers_own_upload_is_still_accepted() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;
    let (_, uploaded) = upload_avatar(app.router(), &cookie, "me.png", "image/png", PNG).await;
    let stored_path = uploaded["avatarUrl"]
        .as_str()
        .expect("avatarUrl")
        .to_owned();

    // The value is trimmed before it is stored, so ownership is judged on the
    // trimmed value: the caller's own path stays theirs with padding around it.
    let (status, body) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(json!({ "avatarUrl": format!("  {stored_path} ") })),
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["avatarUrl"].as_str(), Some(stored_path.as_str()));
    assert_eq!(app.stored_files(), vec![file_name_of(&stored_path)]);
}

#[tokio::test]
async fn ownership_follows_the_file_name_not_the_rows_current_value() {
    let app = test_app().await;
    let cookie = sign_in_consent(&app, "op@example.com").await;
    let id = own_account_id(&app, &cookie).await;
    let (_, uploaded) = upload_avatar(app.router(), &cookie, "me.png", "image/png", PNG).await;
    assert_eq!(
        uploaded["avatarUrl"].as_str(),
        Some(format!("/avatars/{id}.png").as_str())
    );

    // The caller's own id under another stored extension is theirs by the
    // one predicate, even though the row holds the .png.
    let other_extension = format!("/avatars/{id}.gif");
    let (status, body) = send_json(
        app.router(),
        "PUT",
        "/api/accounts/me/profile",
        Some(json!({ "avatarUrl": other_extension })),
        Some(&cookie),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["avatarUrl"].as_str(), Some(other_extension.as_str()));
}
