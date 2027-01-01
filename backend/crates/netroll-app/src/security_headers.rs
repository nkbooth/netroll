// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The hardening headers on every response the app's router produces.
//!
//! Set here and not left to a proxy, so a self-hoster behind any front door
//! has them. HSTS is absent on purpose: the app does not terminate TLS.

use axum::Router;
use axum::http::HeaderValue;
use axum::http::header::{REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS};
use tower_http::set_header::SetResponseHeaderLayer;

/// Wraps `router` so every response it produces carries
/// `X-Content-Type-Options: nosniff` and a `Referrer-Policy`, once each.
///
/// Call it after the last `merge`: a router merged onto the result is not
/// covered.
pub fn with_security_headers(router: Router) -> Router {
    router
        .layer(SetResponseHeaderLayer::overriding(
            X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        // Not `no-referrer`: the "Report abuse" page names the reported page
        // from the same-origin referrer. Other origins get only this origin,
        // so a browser that honours the policy keeps a permalink's token out
        // of the `Referer` it sends them.
        .layer(SetResponseHeaderLayer::overriding(
            REFERRER_POLICY,
            HeaderValue::from_static("strict-origin-when-cross-origin"),
        ))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::get;
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn a_handler_that_sets_either_header_itself_neither_wins_nor_adds_a_second_copy() {
        let router = Router::new().route(
            "/",
            get(|| async {
                [
                    (X_CONTENT_TYPE_OPTIONS, "handler"),
                    (REFERRER_POLICY, "unsafe-url"),
                ]
            }),
        );

        let response = with_security_headers(router)
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        for (name, expected) in [
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (REFERRER_POLICY, "strict-origin-when-cross-origin"),
        ] {
            let values: Vec<_> = response.headers().get_all(&name).iter().collect();
            assert_eq!(values, [expected], "{name}");
        }
    }
}
