// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The IP-keyed tower layers, which judge a request before its handler, and by
//! name the in-handler limiters of [`crate::rate_limit`].

use std::sync::Arc;
use std::time::Duration;

use axum::response::IntoResponse;
use governor::middleware::NoOpMiddleware;
use tower_governor::governor::GovernorConfigBuilder;
use tower_governor::{GovernorError, GovernorLayer};

use super::client_ip::{ClientIpKeyExtractor, TrustedProxies};
use super::problem::ApiError;
pub use crate::rate_limit::{
    AbuseReportRateLimiter, EmailChangeRateLimiter, EmailRateLimiter, FavoriteRateLimiter,
    FavoritesReadRateLimiter, LookupRateLimiter, MAGIC_LINK_SHARE_PER_HOUR,
    MagicLinkAggregateLimiter, MagicLinkShareLimiter, NET_CREATION_BURST, NetCreationRateLimiter,
    SESSION_START_BURST, SelfCheckInRateLimiter, SessionStartRateLimiter,
};

/// Auth-route IP quota: one token replenished
/// every 6 seconds, burst 10 — ~10 admissions/minute/IP once the burst is
/// spent. A blunt secondary defense behind the per-email quota.
///
/// CAUTION: this is a replenish PERIOD in seconds,
/// NOT a requests-per-second rate — `tower_governor`'s `GovernorConfigBuilder`
/// has no rate setter, only a period setter (its own `per_second` method is
/// misleadingly named; its doc says "the interval after which one element ...
/// is replenished in seconds"). Read this constant as "one token every 6s",
/// never as "6 requests/sec".
const AUTH_IP_REPLENISH_PERIOD: Duration = Duration::from_secs(6);
const AUTH_IP_BURST: u32 = 10;

/// Public-read IP quota: deliberately MORE generous than the auth
/// quota — in BOTH burst (30 > 10) and sustained throughput (~15/s > ~10/min).
/// A human browsing discovery, tweaking filters/sort, and opening several
/// permalinks generates bursts of reads, so the ceiling sits well above
/// interactive use while still capping a scraper. Tunable, same posture as
/// [`AUTH_IP_BURST`]/[`AUTH_IP_REPLENISH_PERIOD`]; candidate to lift into `config.rs` if an
/// operator ever needs to tune it without a rebuild (YAGNI for now — a pinned
/// constant matches every other limiter here). MUST stay larger than the auth
/// quota (enforced by a unit test below).
///
/// Unlike [`AUTH_IP_REPLENISH_PERIOD`], THIS constant is a genuine
/// requests-per-second rate, not a period — [`read_replenish_period`] does the
/// rate-to-period conversion `GovernorConfigBuilder` actually needs. Do not
/// pass this directly to a period setter: naively doing so (as an earlier
/// version of this code did) silently turns "15/s" into "one token every 15
/// seconds" (~4/min) — LESS generous than the auth quota, which inverts the
/// intent that public reads be the more generous of the two.
const READ_PER_SECOND: u32 = 15;
/// How many public reads one IP may make back to back before the sustained
/// rate applies.
pub const READ_BURST: u32 = 30;

/// Converts [`READ_PER_SECOND`] (a rate) into the replenish period
/// `GovernorConfigBuilder::period` wants (a duration per token) — see the
/// caution on [`READ_PER_SECOND`] for why this indirection exists. Public so a
/// test can bound what one bucket admits over a measured time.
pub fn read_replenish_period() -> Duration {
    Duration::from_secs(1) / READ_PER_SECOND
}

/// Blunt-instrument IP limit for the public auth routes (10/min/IP,
/// secondary defense behind the per-email quota). Errors keep the
/// problem+json contract.
///
/// Keyed on [`client_ip`](super::client_ip::client_ip) against `proxies`:
/// behind a reverse proxy the TCP peer is the proxy, so keying on it alone
/// would collapse every real client into one bucket, while believing a
/// forwarded header from any peer would let a client that reaches the port
/// directly choose its own bucket. `TRUSTED_PROXIES` decides between the two.
pub(crate) fn ip_governor_layer(
    proxies: Arc<TrustedProxies>,
) -> GovernorLayer<
    ClientIpKeyExtractor,
    NoOpMiddleware<governor::clock::QuantaInstant>,
    axum::body::Body,
> {
    ip_governor_layer_with(
        proxies,
        AUTH_IP_REPLENISH_PERIOD,
        AUTH_IP_BURST,
        "ip rate limiter could not judge the request",
    )
}

/// Public-READ IP limit: the same client-IP keying and problem+json error
/// mapping as [`ip_governor_layer`], but a
/// separate governor with its own, more-generous quota ([`READ_PER_SECOND`]/
/// [`READ_BURST`]). Layered ONLY on the public read routes in
/// `api_router_ip_limited`, never on the bare `api_router` (its
/// key extractor would 500 without a `ConnectInfo`). Its bucket is
/// independent of the auth layer's — throttling reads never touches the auth
/// routes and vice versa.
pub(crate) fn read_ip_governor_layer(
    proxies: Arc<TrustedProxies>,
) -> GovernorLayer<
    ClientIpKeyExtractor,
    NoOpMiddleware<governor::clock::QuantaInstant>,
    axum::body::Body,
> {
    ip_governor_layer_with(
        proxies,
        read_replenish_period(),
        READ_BURST,
        "read rate limiter could not judge the request",
    )
}

/// Shared builder for the two IP tower governors: identical client-IP keying
/// and problem+json error mapping, differing only in the quota
/// (replenish period + burst) and the internal-error message (three-strike DRY
/// — two identical factories). Takes the replenish PERIOD directly (a
/// `Duration`) rather than a rate, so a caller whose own constant is a rate
/// (like [`READ_PER_SECOND`]) must convert it first — see
/// [`read_replenish_period`].
fn ip_governor_layer_with(
    proxies: Arc<TrustedProxies>,
    replenish_period: Duration,
    burst: u32,
    extract_error: &'static str,
) -> GovernorLayer<
    ClientIpKeyExtractor,
    NoOpMiddleware<governor::clock::QuantaInstant>,
    axum::body::Body,
> {
    let config = GovernorConfigBuilder::default()
        .period(replenish_period)
        .burst_size(burst)
        .key_extractor(ClientIpKeyExtractor::new(proxies))
        .finish()
        .expect("static governor config is valid");
    GovernorLayer::new(Arc::new(config)).error_handler(move |err| match err {
        GovernorError::TooManyRequests { wait_time, .. } => ApiError::RateLimited {
            retry_after_secs: wait_time,
        }
        .into_response(),
        GovernorError::UnableToExtractKey | GovernorError::Other { .. } => {
            ApiError::Internal(extract_error).into_response()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_read_ip_quota_is_more_generous_than_the_auth_ip_quota() {
        // Regression guard: `AUTH_IP_REPLENISH_PERIOD`
        // is a period (bigger = slower refill) while `READ_PER_SECOND` is a rate
        // (bigger = faster refill) — comparing the raw constants directly would
        // compare different units. Compare the derived sustained per-minute rate
        // instead, alongside the burst comparison.
        let auth_per_minute = 60.0 / AUTH_IP_REPLENISH_PERIOD.as_secs_f64();
        let read_per_minute = 60.0 / read_replenish_period().as_secs_f64();

        // Both sides are compile-time constants, so clippy (rightly) flags a
        // runtime `assert!` on them as pointless — but this is exactly the
        // regression this test exists to catch, so pin it as a real
        // compile-time assertion instead of silencing the lint.
        const {
            assert!(
                READ_BURST > AUTH_IP_BURST,
                "the read burst must exceed the auth burst"
            )
        };
        assert!(
            read_per_minute > auth_per_minute,
            "the read sustained rate ({read_per_minute}/min) must exceed the auth \
             sustained rate ({auth_per_minute}/min)"
        );
    }
}
