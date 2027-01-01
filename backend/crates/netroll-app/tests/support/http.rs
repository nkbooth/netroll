// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! One request through a router, answered as bytes or as JSON.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::Value;
use tower::ServiceExt;

/// Above any body these helpers read; the avatar tests read theirs to the same limit.
const BODY_LIMIT: usize = 4 * 1024 * 1024;

/// Sends one request, with `body` as JSON when given, and returns the status,
/// the headers and the raw body.
pub async fn send_bytes(
    router: Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let request = builder
        .body(match body {
            Some(value) => Body::from(value.to_string()),
            None => Body::empty(),
        })
        .expect("build request");
    let response = router.oneshot(request).await.expect("route request");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), BODY_LIMIT)
        .await
        .expect("read body");
    (status, headers, bytes.to_vec())
}

/// [`send_bytes`] with the body parsed: `Null` when empty, and a panic when it
/// is not JSON.
pub async fn send_raw(
    router: Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, Value) {
    let (status, headers, bytes) = send_bytes(router, method, uri, body, cookie).await;
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("body is JSON")
    };
    (status, headers, json)
}

/// [`send_raw`] without the headers.
pub async fn send_json(
    router: Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    cookie: Option<&str>,
) -> (StatusCode, Value) {
    let (status, _, json) = send_raw(router, method, uri, body, cookie).await;
    (status, json)
}

/// [`send_raw`] with only the `Set-Cookie` value of the headers.
pub async fn send_json_with_cookie(
    router: Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    cookie: Option<&str>,
) -> (StatusCode, Option<String>, Value) {
    let (status, headers, json) = send_raw(router, method, uri, body, cookie).await;
    (status, set_cookie(&headers), json)
}

/// The response's `Set-Cookie` value, when it has one.
pub fn set_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::SET_COOKIE)
        .map(|value| value.to_str().expect("cookie header is ascii").to_owned())
}
