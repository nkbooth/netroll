// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for the public abuse-report endpoint:
//! real router, real Postgres (a database of its own), capturing fake mailer. Asserts
//! status codes and DB side-effects (the recorded ROW), never response prose
//! (house TDD rule). Reuses the bot-mitigation + IP-limiter hardening.

mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use netroll_app::bot_mitigation::BotMitigation;
use netroll_app::config::resolve_bot_mitigation_secret;
use serde_json::{Value, json};
use support::app::{TestApp, test_app_configured};
use support::bot_mitigation::{BOT_SECRET_RAW, human_form_token};
use tower::ServiceExt;

impl TestApp {
    async fn report_rows(&self) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM abuse_reports")
            .fetch_one(&self.pool)
            .await
            .expect("count reports")
    }
}

/// POSTs JSON with an optional `X-Forwarded-For` (the IP rate-limit key).
async fn post_report(router: Router, body: Value, forwarded_for: Option<&str>) -> StatusCode {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/abuse-reports")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(ip) = forwarded_for {
        builder = builder.header("x-forwarded-for", ip);
    }
    let request = builder.body(Body::from(body.to_string())).expect("build");
    router.oneshot(request).await.expect("route").status()
}

#[tokio::test]
async fn a_valid_report_is_recorded_as_a_row() {
    let app = test_app_configured(|s| s).await;
    let status = post_report(
        app.router(),
        json!({ "body": "someone is spamming net titles", "reporterContact": "W1RPT" }),
        Some("203.0.113.1"),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(app.report_rows().await, 1, "the report persists as a row");
}

#[tokio::test]
async fn an_empty_or_overlong_body_is_rejected_and_writes_no_row() {
    let app = test_app_configured(|s| s).await;

    let empty = post_report(app.router(), json!({ "body": "   " }), Some("203.0.113.2")).await;
    assert_eq!(empty, StatusCode::BAD_REQUEST);

    let overlong = post_report(
        app.router(),
        json!({ "body": "x".repeat(5_000) }),
        Some("203.0.113.2"),
    )
    .await;
    assert_eq!(overlong, StatusCode::BAD_REQUEST);

    assert_eq!(
        app.report_rows().await,
        0,
        "a rejected report writes no row"
    );
}

#[tokio::test]
async fn a_filled_honeypot_is_dropped_with_a_neutral_202_and_no_row() {
    let app = test_app_configured(|s| {
        let secret = resolve_bot_mitigation_secret(Some(BOT_SECRET_RAW.into()))
            .expect("resolves")
            .expect("enabled");
        s.with_bot_mitigation(BotMitigation::with_secret(secret))
    })
    .await;

    let status = post_report(
        app.router(),
        json!({ "body": "spam", "formToken": human_form_token(), "hpField": "http://bot.example" }),
        Some("203.0.113.3"),
    )
    .await;
    // Neutral, success-shaped 202 (no oracle), but NO row recorded.
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        app.report_rows().await,
        0,
        "a bot-dropped report writes no row"
    );
}

#[tokio::test]
async fn a_valid_human_report_passes_bot_mitigation_and_records() {
    let app = test_app_configured(|s| {
        let secret = resolve_bot_mitigation_secret(Some(BOT_SECRET_RAW.into()))
            .expect("resolves")
            .expect("enabled");
        s.with_bot_mitigation(BotMitigation::with_secret(secret))
    })
    .await;

    let status = post_report(
        app.router(),
        json!({ "body": "a genuine report", "formToken": human_form_token(), "hpField": "" }),
        Some("203.0.113.4"),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(app.report_rows().await, 1, "a human report persists");
}

#[tokio::test]
async fn reports_over_the_ip_rate_limit_are_429_and_a_different_ip_is_unaffected() {
    let app = test_app_configured(|s| s).await;
    let noisy = "203.0.113.9";

    // The burst of 5 from one IP passes.
    for n in 0..5 {
        let status = post_report(
            app.router(),
            json!({ "body": format!("report {n}") }),
            Some(noisy),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "report {n} within the burst");
    }
    // The 6th from the SAME IP is throttled.
    let throttled = post_report(app.router(), json!({ "body": "over" }), Some(noisy)).await;
    assert_eq!(throttled, StatusCode::TOO_MANY_REQUESTS);

    // A different IP has its own bucket.
    let other = post_report(
        app.router(),
        json!({ "body": "from elsewhere" }),
        Some("198.51.100.1"),
    )
    .await;
    assert_eq!(other, StatusCode::ACCEPTED, "a different IP is unaffected");
}

#[tokio::test]
async fn a_blank_leading_hop_in_x_forwarded_for_still_keys_on_the_real_ip() {
    // Some proxy chains produce a blank leading hop
    // (`X-Forwarded-For: , 203.0.113.9`). The real address later in the SAME
    // header must still be found and given its OWN bucket — not fall through
    // to the shared `unknown` bucket, which would let this traffic exhaust a
    // bucket other, genuinely-headerless requests also share.
    let app = test_app_configured(|s| s).await;
    let messy = ", 203.0.113.9";

    for n in 0..5 {
        let status = post_report(
            app.router(),
            json!({ "body": format!("report {n}") }),
            Some(messy),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "report {n} within the burst");
    }
    let throttled = post_report(app.router(), json!({ "body": "over" }), Some(messy)).await;
    assert_eq!(
        throttled,
        StatusCode::TOO_MANY_REQUESTS,
        "the real trailing IP has its own bucket, keyed correctly"
    );

    // A genuinely headerless request (the `unknown` bucket) is unaffected —
    // proving the messy header above was NOT keyed as `unknown` too.
    let headerless = post_report(app.router(), json!({ "body": "no header at all" }), None).await;
    assert_eq!(
        headerless,
        StatusCode::ACCEPTED,
        "the unknown bucket was never touched by the messy-header traffic"
    );
}

/// The production router with `TRUSTED_PROXIES` resolved from `raw`.
async fn trusting_router(raw: &str) -> (TestApp, Router) {
    let proxies = netroll_app::config::resolve_trusted_proxies(Some(raw.to_owned()))
        .expect("valid TRUSTED_PROXIES");
    let app = test_app_configured(|s| s.with_trusted_proxies(proxies)).await;
    let router = netroll_app::http::api_router_ip_limited(app.state.clone());
    (app, router)
}

/// POSTs a report from the TCP `peer` with the given `X-Forwarded-For`.
async fn post_report_from(
    router: Router,
    peer: std::net::SocketAddr,
    forwarded_for: &str,
    n: usize,
) -> StatusCode {
    use axum::extract::ConnectInfo;

    let mut request = Request::builder()
        .method("POST")
        .uri("/api/abuse-reports")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", forwarded_for.to_owned())
        .body(Body::from(
            json!({ "body": format!("report {n}") }).to_string(),
        ))
        .expect("build");
    request.extensions_mut().insert(ConnectInfo(peer));
    router.oneshot(request).await.expect("route").status()
}

#[tokio::test]
async fn a_spoofed_forwarded_for_from_an_untrusted_peer_shares_the_peers_bucket() {
    use std::net::SocketAddr;

    let (_app, router) = trusting_router("10.0.0.0/8").await;
    let direct_peer = SocketAddr::from(([192, 0, 2, 30], 40_000));

    let mut statuses = Vec::new();
    for n in 0..6 {
        statuses.push(
            post_report_from(router.clone(), direct_peer, &format!("203.0.113.{n}"), n).await,
        );
    }
    assert!(
        statuses[..5].iter().all(|s| *s == StatusCode::ACCEPTED),
        "the burst is admitted: {statuses:?}"
    );
    assert_eq!(
        statuses[5],
        StatusCode::TOO_MANY_REQUESTS,
        "a spoofed header must not buy a fresh bucket"
    );
}

#[tokio::test]
async fn behind_a_trusted_proxy_reports_key_on_the_rightmost_hop() {
    use std::net::SocketAddr;

    let (_app, router) = trusting_router("10.0.0.0/8").await;
    let proxy_peer = SocketAddr::from(([10, 0, 0, 2], 40_000));

    // Seven real clients behind one forged leftmost hop: keying on the forged
    // hop would trip at the sixth.
    for n in 0..7 {
        let status = post_report_from(
            router.clone(),
            proxy_peer,
            &format!("198.51.100.66, 203.0.113.{n}"),
            n,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::ACCEPTED,
            "distinct real clients get distinct buckets (client {n})"
        );
    }

    // One real client behind a fresh forged prefix each time trips its own
    // bucket.
    let mut last = StatusCode::ACCEPTED;
    for n in 100..106 {
        last = post_report_from(
            router.clone(),
            proxy_peer,
            &format!("192.0.2.{n}, 198.51.100.7"),
            n,
        )
        .await;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn reports_with_no_decidable_address_share_one_bucket() {
    let app = test_app_configured(|s| s).await;

    let mut statuses = Vec::new();
    for n in 0..6 {
        statuses
            .push(post_report(app.router(), json!({ "body": format!("anon {n}") }), None).await);
    }
    assert!(
        statuses[..5].iter().all(|s| *s == StatusCode::ACCEPTED),
        "the burst is admitted: {statuses:?}"
    );
    assert_eq!(
        statuses[5],
        StatusCode::TOO_MANY_REQUESTS,
        "addressless reports share one bucket"
    );

    let addressed = post_report(
        app.router(),
        json!({ "body": "has an address" }),
        Some("203.0.113.77"),
    )
    .await;
    assert_eq!(
        addressed,
        StatusCode::ACCEPTED,
        "an address keeps its own bucket"
    );
}
