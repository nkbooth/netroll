// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The one place the app decides which address a request came from.
//!
//! Every IP-keyed limiter keys through [`client_ip`], so a forwarded header is
//! believed only as far as `TRUSTED_PROXIES` says, and the same way everywhere.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::{ConnectInfo, FromRef, FromRequestParts};
use axum::http::header::FORWARDED;
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap, Request};
use forwarded_header_value::{ForwardedHeaderValue, Identifier};
use ipnet::IpNet;
use tower_governor::GovernorError;
use tower_governor::key_extractor::KeyExtractor;

use crate::state::RuntimeState;

/// The boot-resolved `TRUSTED_PROXIES` set: the peers whose forwarded headers
/// are believed. Empty means unset.
#[derive(Debug, Default)]
pub struct TrustedProxies {
    nets: Vec<IpNet>,
    // Owned by the set, not a process-wide static: every limiter shares the one
    // `Arc` boot resolved, so this is once per boot without tying tests together.
    warned: AtomicBool,
}

impl TrustedProxies {
    /// The unset value: no proxy is configured.
    pub fn unset() -> Self {
        Self::default()
    }

    pub(crate) fn from_nets(nets: Vec<IpNet>) -> Self {
        Self {
            nets,
            warned: AtomicBool::new(false),
        }
    }

    /// True when no proxy is configured.
    pub fn is_unset(&self) -> bool {
        self.nets.is_empty()
    }

    /// True when `ip`, in canonical form, falls inside a configured range.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.nets.iter().any(|net| net.contains(&ip))
    }
}

impl TrustedProxies {
    // True for the first caller only. One swap, so two requests racing on the
    // first misconfigured one cannot both win.
    pub(crate) fn claim_misconfiguration_warning(&self) -> bool {
        !self.warned.swap(true, Ordering::Relaxed)
    }
}

// The set-mode outcomes that collapse every client into one bucket, and so
// point at a `TRUSTED_PROXIES` that does not match the deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ForwardingConcern {
    UntrustedPeerSentForwarding,
    TrustedPeerSentNoForwardedFor,
}

#[cfg(test)]
pub(crate) fn forwarding_concern(
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    proxies: &TrustedProxies,
) -> Option<ForwardingConcern> {
    if proxies.is_unset() {
        return None;
    }
    trusted_decision(peer?.to_canonical(), headers, proxies).1
}

const X_FORWARDED_FOR: &str = "x-forwarded-for";
const X_REAL_IP: &str = "x-real-ip";

/// Decides the client IP of a request.
///
/// `peer` is the TCP peer, absent only when no `ConnectInfo` is wired. With
/// `TRUSTED_PROXIES` set, forwarded headers count only from a peer inside it,
/// and then the client is the rightmost `X-Forwarded-For` hop outside it. Unset
/// keeps the reading every limiter used before the setting existed: the
/// leftmost address of `X-Forwarded-For`, `X-Real-Ip`, `Forwarded`, the peer.
pub fn client_ip(
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    proxies: &TrustedProxies,
) -> Option<IpAddr> {
    if proxies.is_unset() {
        unset_client_ip(peer, headers)
    } else {
        let peer = peer?.to_canonical();
        let (client, concern) = trusted_decision(peer, headers, proxies);
        if let Some(concern) = concern
            && proxies.claim_misconfiguration_warning()
        {
            warn_of_misconfiguration(peer, concern);
        }
        Some(client)
    }
}

fn warn_of_misconfiguration(peer: IpAddr, concern: ForwardingConcern) {
    match concern {
        ForwardingConcern::UntrustedPeerSentForwarding => tracing::warn!(
            %peer,
            "forwarded headers ignored from a peer outside TRUSTED_PROXIES; if that peer is \
             your proxy, every client behind it shares one rate-limit bucket and one \
             client's share of live sockets (logged once per boot)"
        ),
        ForwardingConcern::TrustedPeerSentNoForwardedFor => tracing::warn!(
            %peer,
            "a peer inside TRUSTED_PROXIES sent no usable X-Forwarded-For, so it is \
             rate-limited, and capped on live sockets, as one client (logged once per boot)"
        ),
    }
}

fn unset_client_ip(peer: Option<IpAddr>, headers: &HeaderMap) -> Option<IpAddr> {
    leftmost_forwarded_for(headers)
        .or_else(|| x_real_ip(headers))
        .or_else(|| forwarded_for(headers))
        .or(peer)
}

// Only the first line, and no `ip:port` form: tower_governor's reading, kept
// exactly so an instance that never sets `TRUSTED_PROXIES` keys as it did.
fn leftmost_forwarded_for(headers: &HeaderMap) -> Option<IpAddr> {
    headers
        .get(X_FORWARDED_FOR)
        .and_then(|value| value.to_str().ok())
        .and_then(|line| {
            line.split(',')
                .find_map(|hop| hop.trim().parse::<IpAddr>().ok())
        })
}

// Untrimmed, unlike the hops above: tower_governor parsed this header as sent.
fn x_real_ip(headers: &HeaderMap) -> Option<IpAddr> {
    headers
        .get(X_REAL_IP)
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.parse::<IpAddr>().ok())
}

fn forwarded_for(headers: &HeaderMap) -> Option<IpAddr> {
    headers.get_all(FORWARDED).iter().find_map(|value| {
        let parsed = ForwardedHeaderValue::from_forwarded(value.to_str().ok()?).ok()?;
        parsed
            .iter()
            .filter_map(|element| element.forwarded_for.as_ref())
            .find_map(|identifier| match identifier {
                Identifier::SocketAddr(addr) => Some(addr.ip()),
                Identifier::IpAddr(ip) => Some(*ip),
                _ => None,
            })
    })
}

// One walk decides both the client and whether the request is a concern, so the
// warning can never describe a different reading than the limiter keyed on.
fn trusted_decision(
    peer: IpAddr,
    headers: &HeaderMap,
    proxies: &TrustedProxies,
) -> (IpAddr, Option<ForwardingConcern>) {
    if !proxies.contains(peer) {
        if carries_forwarding(headers) {
            tracing::debug!(%peer, "forwarded headers ignored from a peer outside TRUSTED_PROXIES");
            return (peer, Some(ForwardingConcern::UntrustedPeerSentForwarding));
        }
        return (peer, None);
    }
    // Every line, joined in order: a client may send its own line ahead of the
    // proxy's, so reading only one line would let it choose.
    let lines: Vec<&str> = headers
        .get_all(X_FORWARDED_FOR)
        .iter()
        .map(|value| value.to_str().unwrap_or(""))
        .collect();
    let mut nearest_trusted = None;
    for hop in lines.iter().flat_map(|line| line.split(',')).rev() {
        // A hop no address parses from can only come from a misbehaving
        // trusted proxy; stopping keeps a garbage string from ever becoming a
        // bucket, and keys on the last address a trusted hop vouched for.
        let Some(hop) = parse_hop(hop) else {
            break;
        };
        if !proxies.contains(hop) {
            return (hop, None);
        }
        nearest_trusted = Some(hop);
    }
    match nearest_trusted {
        Some(hop) => (hop, None),
        // No hop at all, forwarded or readable: the proxy named no client.
        None => (peer, Some(ForwardingConcern::TrustedPeerSentNoForwardedFor)),
    }
}

fn parse_hop(hop: &str) -> Option<IpAddr> {
    let hop = hop.trim();
    hop.parse::<IpAddr>()
        .or_else(|_| hop.parse::<SocketAddr>().map(|addr| addr.ip()))
        .ok()
        .map(|ip| ip.to_canonical())
}

fn carries_forwarding(headers: &HeaderMap) -> bool {
    [X_FORWARDED_FOR, X_REAL_IP, FORWARDED.as_str()]
        .iter()
        .any(|name| headers.contains_key(*name))
}

fn peer_ip(extensions: &Extensions) -> Option<IpAddr> {
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip())
        .or_else(|| extensions.get::<SocketAddr>().map(SocketAddr::ip))
}

/// The tower governors' key: the [`client_ip`] of the request.
#[derive(Debug, Clone)]
pub struct ClientIpKeyExtractor {
    proxies: Arc<TrustedProxies>,
}

impl ClientIpKeyExtractor {
    /// Keys on the client IP as judged against `proxies`.
    pub fn new(proxies: Arc<TrustedProxies>) -> Self {
        Self { proxies }
    }
}

impl KeyExtractor for ClientIpKeyExtractor {
    type Key = IpAddr;

    fn extract<T>(&self, req: &Request<T>) -> Result<Self::Key, GovernorError> {
        client_ip(peer_ip(req.extensions()), req.headers(), &self.proxies)
            .ok_or(GovernorError::UnableToExtractKey)
    }
}

/// Handler extractor carrying the request's [`client_ip`], for the in-handler
/// limiters a tower layer cannot express.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub Option<IpAddr>);

impl ClientIp {
    /// The limiter key: the address, or one shared `unknown` bucket when no
    /// address could be decided.
    pub fn limiter_key(&self) -> String {
        match self.0 {
            Some(ip) => ip.to_string(),
            None => "unknown".to_owned(),
        }
    }

    /// The general-pool share key: an IPv4 address (an IPv4-mapped IPv6 one
    /// counts as IPv4), an IPv6 address masked to its /64, or the one shared
    /// `unknown` bucket. A /64 is the smallest block one IPv6 subscriber is
    /// routinely handed, so keying the full address would hand each client
    /// 2^64 buckets.
    pub fn share_key(&self) -> String {
        match self.0.map(|ip| ip.to_canonical()) {
            Some(IpAddr::V4(v4)) => v4.to_string(),
            Some(IpAddr::V6(v6)) => {
                let network = Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64));
                format!("{network}/64")
            }
            None => self.limiter_key(),
        }
    }
}

/// The client key the live-socket cap counts a socket under. A held socket
/// does not refill the way a rate bucket does, so the key never comes from a
/// header the peer chose: with no trusted proxy configured it is the TCP peer,
/// and with none wired it is the one shared `unknown` bucket.
pub fn socket_cap_key(
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    proxies: &TrustedProxies,
) -> String {
    let client = if proxies.is_unset() {
        peer
    } else {
        client_ip(peer, headers, proxies)
    };
    ClientIp(client).share_key()
}

/// Handler extractor carrying the request's [`socket_cap_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketCapKey(pub String);

impl<S> FromRequestParts<S> for SocketCapKey
where
    RuntimeState: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let runtime = RuntimeState::from_ref(state);
        Ok(Self(socket_cap_key(
            peer_ip(&parts.extensions),
            &parts.headers,
            &runtime.trusted_proxies,
        )))
    }
}

impl<S> FromRequestParts<S> for ClientIp
where
    RuntimeState: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let runtime = RuntimeState::from_ref(state);
        Ok(Self(client_ip(
            peer_ip(&parts.extensions),
            &parts.headers,
            &runtime.trusted_proxies,
        )))
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    const PEER: &str = "192.0.2.10";
    const PROXY: &str = "10.0.0.2";

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("test IP")
    }

    fn trusting(ranges: &[&str]) -> TrustedProxies {
        TrustedProxies::from_nets(
            ranges
                .iter()
                .map(|range| range.parse().expect("test range"))
                .collect(),
        )
    }

    fn private_ten() -> TrustedProxies {
        trusting(&["10.0.0.0/8"])
    }

    /// Builds a header map, appending repeated names as separate lines.
    fn headers(lines: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in lines {
            map.append(*name, HeaderValue::from_str(value).expect("test header"));
        }
        map
    }

    // --- TrustedProxies ---

    #[test]
    fn a_range_contains_its_members_and_not_its_neighbours() {
        let proxies = trusting(&["10.0.0.0/8", "2001:db8::/32"]);
        assert!(proxies.contains(ip("10.200.3.4")));
        assert!(proxies.contains(ip("2001:db8::1")));
        assert!(!proxies.contains(ip("11.0.0.1")));
        assert!(!proxies.contains(ip("2001:db9::1")));
    }

    #[test]
    fn an_ipv4_mapped_address_matches_an_ipv4_range() {
        assert!(private_ten().contains(ip("::ffff:10.0.0.2")));
    }

    #[test]
    fn the_unset_value_contains_nothing() {
        assert!(TrustedProxies::unset().is_unset());
        assert!(!TrustedProxies::unset().contains(ip(PROXY)));
    }

    // --- Unset: the governors' old chain ---

    #[test]
    fn unset_takes_the_leftmost_parseable_forwarded_for_hop() {
        let map = headers(&[("x-forwarded-for", "junk, 203.0.113.5, 198.51.100.1")]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &map, &TrustedProxies::unset()),
            Some(ip("203.0.113.5"))
        );
    }

    #[test]
    fn unset_reads_only_the_first_forwarded_for_line() {
        let map = headers(&[
            ("x-forwarded-for", "junk"),
            ("x-forwarded-for", "203.0.113.5"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &map, &TrustedProxies::unset()),
            Some(ip(PEER))
        );
    }

    #[test]
    fn unset_falls_back_to_x_real_ip() {
        let map = headers(&[("x-real-ip", "203.0.113.6")]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &map, &TrustedProxies::unset()),
            Some(ip("203.0.113.6"))
        );
    }

    #[test]
    fn unset_falls_back_to_the_forwarded_header() {
        let plain = headers(&[("forwarded", "for=203.0.113.43;proto=https")]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &plain, &TrustedProxies::unset()),
            Some(ip("203.0.113.43"))
        );
        let with_port = headers(&[("forwarded", "for=\"[2001:db8::7]:4711\"")]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &with_port, &TrustedProxies::unset()),
            Some(ip("2001:db8::7"))
        );
    }

    #[test]
    fn unset_prefers_forwarded_for_then_x_real_ip_then_forwarded() {
        let all = headers(&[
            ("forwarded", "for=203.0.113.3"),
            ("x-real-ip", "203.0.113.2"),
            ("x-forwarded-for", "203.0.113.1"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &all, &TrustedProxies::unset()),
            Some(ip("203.0.113.1"))
        );
        let no_xff = headers(&[
            ("forwarded", "for=203.0.113.3"),
            ("x-real-ip", "203.0.113.2"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &no_xff, &TrustedProxies::unset()),
            Some(ip("203.0.113.2"))
        );
    }

    #[test]
    fn unset_with_no_header_is_the_peer() {
        assert_eq!(
            client_ip(Some(ip(PEER)), &HeaderMap::new(), &TrustedProxies::unset()),
            Some(ip(PEER))
        );
        assert_eq!(
            client_ip(None, &HeaderMap::new(), &TrustedProxies::unset()),
            None
        );
    }

    #[test]
    fn unset_believes_a_header_even_with_no_peer() {
        let map = headers(&[("x-forwarded-for", "203.0.113.5")]);
        assert_eq!(
            client_ip(None, &map, &TrustedProxies::unset()),
            Some(ip("203.0.113.5"))
        );
    }

    // --- Set: the rightmost untrusted hop, from a trusted peer only ---

    #[test]
    fn an_untrusted_peer_is_the_client_whatever_it_forwards() {
        let map = headers(&[
            ("x-forwarded-for", "203.0.113.5"),
            ("x-real-ip", "203.0.113.6"),
            ("forwarded", "for=203.0.113.7"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &map, &private_ten()),
            Some(ip(PEER))
        );
    }

    #[test]
    fn a_trusted_peer_yields_the_rightmost_hop_not_a_forged_leftmost_one() {
        let map = headers(&[("x-forwarded-for", "198.51.100.66, 203.0.113.5")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &map, &private_ten()),
            Some(ip("203.0.113.5"))
        );
    }

    #[test]
    fn trusted_hops_are_skipped_walking_right_to_left() {
        let map = headers(&[("x-forwarded-for", "198.51.100.66, 203.0.113.5, 10.1.1.1")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &map, &private_ten()),
            Some(ip("203.0.113.5"))
        );
    }

    #[test]
    fn every_forwarded_for_line_is_read_as_one_list() {
        let attacker_first = headers(&[
            ("x-forwarded-for", "198.51.100.66"),
            ("x-forwarded-for", "203.0.113.5"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &attacker_first, &private_ten()),
            Some(ip("203.0.113.5"))
        );
        let proxy_last = headers(&[
            ("x-forwarded-for", "203.0.113.5"),
            ("x-forwarded-for", "10.1.1.1"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &proxy_last, &private_ten()),
            Some(ip("203.0.113.5"))
        );
    }

    #[test]
    fn a_hop_with_a_port_is_read_as_its_address() {
        let v4 = headers(&[("x-forwarded-for", "203.0.113.5:4711")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &v4, &private_ten()),
            Some(ip("203.0.113.5"))
        );
        let v6 = headers(&[("x-forwarded-for", "[2001:db8::5]:4711")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &v6, &private_ten()),
            Some(ip("2001:db8::5"))
        );
    }

    #[test]
    fn ipv4_mapped_peers_and_hops_compare_as_ipv4() {
        let map = headers(&[("x-forwarded-for", "::ffff:203.0.113.5, ::ffff:10.1.1.1")]);
        assert_eq!(
            client_ip(Some(ip("::ffff:10.0.0.2")), &map, &private_ten()),
            Some(ip("203.0.113.5"))
        );
    }

    #[test]
    fn an_unparseable_hop_stops_at_the_nearest_trusted_address_to_its_right() {
        let after_a_hop = headers(&[("x-forwarded-for", "203.0.113.5, junk, 10.1.1.1")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &after_a_hop, &private_ten()),
            Some(ip("10.1.1.1"))
        );
        let blank = headers(&[("x-forwarded-for", "203.0.113.5, , 10.1.1.1")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &blank, &private_ten()),
            Some(ip("10.1.1.1"))
        );
        let next_to_peer = headers(&[("x-forwarded-for", "203.0.113.5, junk")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &next_to_peer, &private_ten()),
            Some(ip(PROXY))
        );
    }

    #[test]
    fn when_every_hop_is_trusted_the_leftmost_hop_is_the_client() {
        let map = headers(&[("x-forwarded-for", "10.0.0.5, 10.0.0.6")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &map, &private_ten()),
            Some(ip("10.0.0.5"))
        );
    }

    #[test]
    fn a_trusted_peer_without_forwarded_for_is_the_client() {
        assert_eq!(
            client_ip(Some(ip(PROXY)), &HeaderMap::new(), &private_ten()),
            Some(ip(PROXY))
        );
    }

    #[test]
    fn set_ignores_x_real_ip_and_forwarded_even_from_a_trusted_peer() {
        let map = headers(&[
            ("x-real-ip", "203.0.113.6"),
            ("forwarded", "for=203.0.113.7"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &map, &private_ten()),
            Some(ip(PROXY))
        );
    }

    #[test]
    fn set_with_no_peer_decides_nothing() {
        let map = headers(&[("x-forwarded-for", "203.0.113.5")]);
        assert_eq!(client_ip(None, &map, &private_ten()), None);
    }

    #[test]
    fn unset_falls_through_a_header_with_no_parseable_address() {
        let to_real_ip = headers(&[("x-forwarded-for", "junk"), ("x-real-ip", "203.0.113.2")]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &to_real_ip, &TrustedProxies::unset()),
            Some(ip("203.0.113.2"))
        );
        let to_forwarded = headers(&[
            ("x-forwarded-for", "junk"),
            ("x-real-ip", "junk"),
            ("forwarded", "for=203.0.113.3"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &to_forwarded, &TrustedProxies::unset()),
            Some(ip("203.0.113.3"))
        );
        let to_peer = headers(&[
            ("x-forwarded-for", "junk"),
            ("x-real-ip", "junk"),
            ("forwarded", "for=unknown"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &to_peer, &TrustedProxies::unset()),
            Some(ip(PEER))
        );
    }

    #[test]
    fn unset_reads_every_forwarded_line_and_skips_obfuscated_elements() {
        let one_line = headers(&[("forwarded", "for=unknown, for=203.0.113.9")]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &one_line, &TrustedProxies::unset()),
            Some(ip("203.0.113.9"))
        );
        let two_lines = headers(&[
            ("forwarded", "for=_hidden"),
            ("forwarded", "for=203.0.113.8"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &two_lines, &TrustedProxies::unset()),
            Some(ip("203.0.113.8"))
        );
    }

    #[test]
    fn unset_does_not_read_a_hop_with_a_port() {
        let map = headers(&[("x-forwarded-for", "203.0.113.5:4711, 198.51.100.1")]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &map, &TrustedProxies::unset()),
            Some(ip("198.51.100.1"))
        );
    }

    #[test]
    fn unset_returns_a_mapped_hop_as_parsed() {
        let map = headers(&[("x-forwarded-for", "::ffff:203.0.113.5")]);
        assert_eq!(
            client_ip(Some(ip(PEER)), &map, &TrustedProxies::unset()),
            Some(ip("::ffff:203.0.113.5"))
        );
    }

    #[test]
    fn set_returns_a_mapped_untrusted_peer_as_ipv4() {
        assert_eq!(
            client_ip(
                Some(ip("::ffff:192.0.2.10")),
                &HeaderMap::new(),
                &private_ten()
            ),
            Some(ip(PEER))
        );
    }

    #[test]
    fn set_reads_only_forwarded_for_when_every_header_is_present() {
        let all = headers(&[
            ("x-forwarded-for", "203.0.113.5"),
            ("x-real-ip", "203.0.113.6"),
            ("forwarded", "for=203.0.113.7"),
        ]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &all, &private_ten()),
            Some(ip("203.0.113.5"))
        );
        let unusable_xff = headers(&[("x-forwarded-for", "junk"), ("x-real-ip", "203.0.113.6")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &unusable_xff, &private_ten()),
            Some(ip(PROXY))
        );
    }

    #[test]
    fn a_trusted_peer_with_an_empty_forwarded_for_is_the_client() {
        let map = headers(&[("x-forwarded-for", "")]);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &map, &private_ten()),
            Some(ip(PROXY))
        );
    }

    // --- P2: unset `X-Real-Ip` is read as the governors read it, untrimmed ---

    #[test]
    fn unset_does_not_trim_x_real_ip_and_falls_through_to_forwarded() {
        for padded in [
            " 203.0.113.6",
            "203.0.113.6 ",
            " 203.0.113.6 ",
            "\t203.0.113.6",
        ] {
            let map = headers(&[("x-real-ip", padded), ("forwarded", "for=203.0.113.3")]);
            assert_eq!(
                client_ip(Some(ip(PEER)), &map, &TrustedProxies::unset()),
                Some(ip("203.0.113.3")),
                "x-real-ip {padded:?} is not an address as sent"
            );
        }
    }

    #[test]
    fn unset_does_not_trim_x_real_ip_and_falls_through_to_the_peer() {
        for padded in [" 203.0.113.6", "203.0.113.6 ", "\t203.0.113.6\t"] {
            let map = headers(&[("x-real-ip", padded)]);
            assert_eq!(
                client_ip(Some(ip(PEER)), &map, &TrustedProxies::unset()),
                Some(ip(PEER)),
                "x-real-ip {padded:?} is not an address as sent"
            );
        }
    }

    // --- P17: which set-mode requests deserve the once-per-boot warning ---

    #[test]
    fn an_untrusted_peer_sending_any_forwarding_header_is_a_concern() {
        for (name, value) in [
            ("x-forwarded-for", "203.0.113.5"),
            ("x-real-ip", "203.0.113.6"),
            ("forwarded", "for=203.0.113.7"),
        ] {
            let map = headers(&[(name, value)]);
            assert_eq!(
                forwarding_concern(Some(ip(PEER)), &map, &private_ten()),
                Some(ForwardingConcern::UntrustedPeerSentForwarding),
                "{name} from a peer outside the set"
            );
        }
    }

    #[test]
    fn a_mapped_untrusted_peer_sending_forwarded_for_is_a_concern() {
        let map = headers(&[("x-forwarded-for", "203.0.113.5")]);
        assert_eq!(
            forwarding_concern(Some(ip("::ffff:192.0.2.10")), &map, &private_ten()),
            Some(ForwardingConcern::UntrustedPeerSentForwarding)
        );
    }

    #[test]
    fn a_trusted_peer_sending_no_forwarded_for_is_a_concern() {
        assert_eq!(
            forwarding_concern(Some(ip(PROXY)), &HeaderMap::new(), &private_ten()),
            Some(ForwardingConcern::TrustedPeerSentNoForwardedFor)
        );
        let other_headers_only = headers(&[
            ("x-real-ip", "203.0.113.6"),
            ("forwarded", "for=203.0.113.7"),
        ]);
        assert_eq!(
            forwarding_concern(Some(ip(PROXY)), &other_headers_only, &private_ten()),
            Some(ForwardingConcern::TrustedPeerSentNoForwardedFor),
            "set mode reads only x-forwarded-for, so the others do not count"
        );
        assert_eq!(
            forwarding_concern(
                Some(ip("::ffff:10.0.0.2")),
                &HeaderMap::new(),
                &private_ten()
            ),
            Some(ForwardingConcern::TrustedPeerSentNoForwardedFor),
            "a mapped peer inside the set"
        );
    }

    #[test]
    fn a_trusted_peer_whose_forwarded_for_yields_no_hop_is_a_concern() {
        let mut non_utf8 = HeaderMap::new();
        non_utf8.append(
            X_FORWARDED_FOR,
            HeaderValue::from_bytes(b"\xff203.0.113.5").expect("obs-text header"),
        );
        for map in [
            headers(&[("x-forwarded-for", "")]),
            headers(&[("x-forwarded-for", " ")]),
            headers(&[("x-forwarded-for", "junk")]),
            headers(&[("x-forwarded-for", "203.0.113.5, junk")]),
            headers(&[("x-forwarded-for", "203.0.113.5, ")]),
            headers(&[("x-forwarded-for", ""), ("x-forwarded-for", "")]),
            non_utf8,
        ] {
            assert_eq!(
                forwarding_concern(Some(ip(PROXY)), &map, &private_ten()),
                Some(ForwardingConcern::TrustedPeerSentNoForwardedFor),
                "{map:?}"
            );
        }
    }

    #[test]
    fn a_request_that_resolves_as_configured_is_no_concern() {
        let forwarded = headers(&[("x-forwarded-for", "203.0.113.5")]);
        assert_eq!(
            forwarding_concern(Some(ip(PROXY)), &forwarded, &private_ten()),
            None,
            "a trusted peer that forwards"
        );
        assert_eq!(
            forwarding_concern(Some(ip(PEER)), &HeaderMap::new(), &private_ten()),
            None,
            "a direct client that forwards nothing"
        );
        assert_eq!(
            forwarding_concern(None, &forwarded, &private_ten()),
            None,
            "no peer, nothing to judge"
        );
    }

    #[test]
    fn garbage_behind_a_trusted_hop_is_no_concern_and_keys_on_that_hop() {
        let map = headers(&[("x-forwarded-for", "203.0.113.5, junk, 10.1.1.1")]);
        let proxies = private_ten();
        assert_eq!(forwarding_concern(Some(ip(PROXY)), &map, &proxies), None);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &map, &proxies),
            Some(ip("10.1.1.1"))
        );
        assert!(proxies.claim_misconfiguration_warning());
    }

    #[test]
    fn an_all_trusted_chain_is_no_concern_and_keys_on_the_leftmost_hop() {
        let map = headers(&[("x-forwarded-for", "10.0.0.5, 10.0.0.6")]);
        let proxies = private_ten();
        assert_eq!(forwarding_concern(Some(ip(PROXY)), &map, &proxies), None);
        assert_eq!(
            client_ip(Some(ip(PROXY)), &map, &proxies),
            Some(ip("10.0.0.5"))
        );
        assert!(proxies.claim_misconfiguration_warning());
    }

    #[test]
    fn unset_mode_is_never_a_concern() {
        let every_header = headers(&[
            ("x-forwarded-for", "203.0.113.5"),
            ("x-real-ip", "203.0.113.6"),
            ("forwarded", "for=203.0.113.7"),
        ]);
        for map in [&every_header, &HeaderMap::new()] {
            for peer in [Some(ip(PEER)), Some(ip(PROXY)), None] {
                assert_eq!(
                    forwarding_concern(peer, map, &TrustedProxies::unset()),
                    None
                );
            }
        }
    }

    // --- P17: the warning is claimed once per resolved set ---

    #[test]
    fn the_misconfiguration_warning_is_claimed_exactly_once() {
        let proxies = private_ten();
        let claims = (0..100)
            .filter(|_| proxies.claim_misconfiguration_warning())
            .count();
        assert_eq!(claims, 1);
    }

    #[test]
    fn the_misconfiguration_warning_is_claimed_once_across_threads() {
        const WORKERS: usize = 8;
        // One release can miss a check-then-set race; fifty fresh sets rarely do.
        for round in 0..50 {
            let proxies = private_ten();
            let start = std::sync::Barrier::new(WORKERS);
            let claims: usize = std::thread::scope(|scope| {
                let workers: Vec<_> = (0..WORKERS)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            (0..200)
                                .filter(|_| proxies.claim_misconfiguration_warning())
                                .count()
                        })
                    })
                    .collect();
                workers
                    .into_iter()
                    .map(|worker| worker.join().expect("worker"))
                    .sum()
            });
            assert_eq!(claims, 1, "round {round}");
        }
    }

    #[test]
    fn each_resolved_set_has_its_own_claim() {
        let first = private_ten();
        let second = private_ten();
        assert!(first.claim_misconfiguration_warning());
        assert!(
            second.claim_misconfiguration_warning(),
            "the guard belongs to the set, not the process"
        );
        assert!(!first.claim_misconfiguration_warning());
        assert!(!second.claim_misconfiguration_warning());
    }

    #[test]
    fn deciding_a_request_spends_the_claim_exactly_when_it_is_a_concern() {
        let spoofed = || headers(&[("x-forwarded-for", "203.0.113.5")]);
        let rows: Vec<(TrustedProxies, Option<IpAddr>, HeaderMap, bool)> = vec![
            (private_ten(), Some(ip(PEER)), spoofed(), true),
            (
                private_ten(),
                Some(ip(PEER)),
                headers(&[("x-real-ip", "203.0.113.6")]),
                true,
            ),
            (
                private_ten(),
                Some(ip(PEER)),
                headers(&[("forwarded", "for=203.0.113.7")]),
                true,
            ),
            (
                private_ten(),
                Some(ip("::ffff:192.0.2.10")),
                spoofed(),
                true,
            ),
            (private_ten(), Some(ip(PROXY)), HeaderMap::new(), true),
            (
                private_ten(),
                Some(ip("::ffff:10.0.0.2")),
                HeaderMap::new(),
                true,
            ),
            (
                private_ten(),
                Some(ip(PROXY)),
                headers(&[("x-real-ip", "203.0.113.6")]),
                true,
            ),
            (
                private_ten(),
                Some(ip(PROXY)),
                headers(&[("x-forwarded-for", "")]),
                true,
            ),
            (
                private_ten(),
                Some(ip(PROXY)),
                headers(&[("x-forwarded-for", "junk")]),
                true,
            ),
            (
                private_ten(),
                Some(ip(PROXY)),
                headers(&[("x-forwarded-for", "203.0.113.5, junk")]),
                true,
            ),
            (private_ten(), Some(ip(PROXY)), spoofed(), false),
            (
                private_ten(),
                Some(ip(PROXY)),
                headers(&[("x-forwarded-for", "203.0.113.5, 10.1.1.1")]),
                false,
            ),
            (private_ten(), Some(ip(PEER)), HeaderMap::new(), false),
            (private_ten(), None, spoofed(), false),
            (private_ten(), None, HeaderMap::new(), false),
            (TrustedProxies::unset(), Some(ip(PEER)), spoofed(), false),
            (
                TrustedProxies::unset(),
                Some(ip(PROXY)),
                HeaderMap::new(),
                false,
            ),
        ];
        for (proxies, peer, map, concerning) in rows {
            client_ip(peer, &map, &proxies);
            let spent = !proxies.claim_misconfiguration_warning();
            assert_eq!(spent, concerning, "claim after {peer:?} {map:?}");
            assert_eq!(
                forwarding_concern(peer, &map, &proxies).is_some(),
                spent,
                "the concern and the claim agree for {peer:?} {map:?}"
            );
        }
    }

    #[test]
    fn deciding_a_healthy_request_leaves_the_claim_unspent() {
        let forwarded = headers(&[("x-forwarded-for", "203.0.113.5")]);
        let behind_proxy = private_ten();
        client_ip(Some(ip(PROXY)), &forwarded, &behind_proxy);
        client_ip(Some(ip(PEER)), &HeaderMap::new(), &behind_proxy);
        client_ip(None, &forwarded, &behind_proxy);
        assert!(behind_proxy.claim_misconfiguration_warning());
    }

    #[test]
    fn the_key_extractor_spends_the_claim_of_the_set_it_shares() {
        let proxies = Arc::new(private_ten());
        let extractor = ClientIpKeyExtractor::new(Arc::clone(&proxies));
        let mut request = Request::builder()
            .header("x-forwarded-for", "203.0.113.5")
            .body(())
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 10], 1))));
        assert_eq!(extractor.extract(&request).ok(), Some(ip(PEER)));
        assert!(!proxies.claim_misconfiguration_warning());
    }

    // --- Peer discovery ---

    #[test]
    fn the_key_extractor_falls_back_to_a_bare_socket_addr_extension() {
        let extractor = ClientIpKeyExtractor::new(Arc::new(TrustedProxies::unset()));
        let mut bare = Request::builder().body(()).expect("request");
        bare.extensions_mut()
            .insert(SocketAddr::from(([192, 0, 2, 40], 1)));
        assert_eq!(extractor.extract(&bare).ok(), Some(ip("192.0.2.40")));

        let mut both = Request::builder().body(()).expect("request");
        both.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 41], 1))));
        both.extensions_mut()
            .insert(SocketAddr::from(([192, 0, 2, 42], 1)));
        assert_eq!(extractor.extract(&both).ok(), Some(ip("192.0.2.41")));
    }

    // --- The live-socket cap's key ---

    #[test]
    fn unset_keys_a_socket_on_its_peer_whatever_it_forwards() {
        let unset = TrustedProxies::unset();
        let peer = Some(ip(PEER));
        for forwarding in [
            headers(&[("x-forwarded-for", "203.0.113.5")]),
            headers(&[("x-real-ip", "203.0.113.5")]),
            headers(&[("forwarded", "for=203.0.113.5")]),
        ] {
            assert_eq!(
                socket_cap_key(peer, &forwarding, &unset),
                PEER,
                "a header the peer chose is not its key: {forwarding:?}"
            );
        }
        assert_eq!(socket_cap_key(peer, &HeaderMap::new(), &unset), PEER);
    }

    #[test]
    fn unset_keys_two_forwarded_addresses_from_one_peer_alike_and_two_peers_apart() {
        let unset = TrustedProxies::unset();
        let first = headers(&[("x-forwarded-for", "203.0.113.5")]);
        let second = headers(&[("x-forwarded-for", "203.0.113.6")]);

        assert_eq!(
            socket_cap_key(Some(ip(PEER)), &first, &unset),
            socket_cap_key(Some(ip(PEER)), &second, &unset),
            "rotating the header does not mint a new client"
        );
        assert_ne!(
            socket_cap_key(Some(ip("192.0.2.11")), &first, &unset),
            socket_cap_key(Some(ip(PEER)), &first, &unset),
            "two peers naming one address stay two clients"
        );
    }

    #[test]
    fn unset_with_no_peer_is_the_shared_bucket_whatever_is_forwarded() {
        let unset = TrustedProxies::unset();
        let forwarding = headers(&[("x-forwarded-for", "203.0.113.5")]);

        assert_eq!(
            socket_cap_key(None, &forwarding, &unset),
            ClientIp(None).share_key(),
            "with no peer to key on, a header still decides nothing"
        );
        assert_eq!(
            socket_cap_key(None, &HeaderMap::new(), &unset),
            ClientIp(None).share_key()
        );
    }

    #[test]
    fn unset_keys_an_ipv6_peer_on_its_64() {
        let unset = TrustedProxies::unset();
        let forwarding = headers(&[("x-forwarded-for", "203.0.113.5")]);

        assert_eq!(
            socket_cap_key(Some(ip("2001:db8:1:2::9")), &forwarding, &unset),
            share_key_of("2001:db8:1:2::1")
        );
    }

    #[test]
    fn set_keys_a_socket_on_the_client_a_trusted_proxy_forwards() {
        let forwarding = headers(&[("x-forwarded-for", "203.0.113.5")]);

        assert_eq!(
            socket_cap_key(Some(ip(PROXY)), &forwarding, &private_ten()),
            "203.0.113.5",
            "behind a configured proxy the forwarded client is the key, as before"
        );
        assert_eq!(
            socket_cap_key(Some(ip(PEER)), &forwarding, &private_ten()),
            PEER,
            "an untrusted peer is its own key, as before"
        );
        assert_eq!(
            socket_cap_key(None, &forwarding, &private_ten()),
            ClientIp(None).share_key()
        );
    }

    // --- The general-pool share key ---

    fn share_key_of(text: &str) -> String {
        ClientIp(Some(ip(text))).share_key()
    }

    #[test]
    fn two_ipv6_clients_in_one_64_share_a_key_and_a_neighbouring_64_does_not() {
        let first = share_key_of("2001:db8:1:2::1");
        assert_eq!(first, share_key_of("2001:db8:1:2:ffff:ffff:ffff:ffff"));
        assert_eq!(
            first,
            share_key_of("2001:db8:1:2::"),
            "the key is the /64 itself, so any host in it lands on one bucket"
        );
        assert_ne!(first, share_key_of("2001:db8:1:3::1"));
        assert_ne!(first, share_key_of("2001:db8:1:1:ffff:ffff:ffff:ffff"));
    }

    #[test]
    fn an_ipv4_mapped_address_keys_as_the_ipv4_client_it_is() {
        assert_eq!(share_key_of("::ffff:192.0.2.7"), share_key_of("192.0.2.7"));
        assert_ne!(
            share_key_of("::ffff:192.0.2.7"),
            share_key_of("::ffff:192.0.2.8"),
            "a mapped address is not folded into the /64 every mapped address shares"
        );
    }

    #[test]
    fn ipv4_clients_keep_one_key_per_address_and_an_undecided_one_shares_one_bucket() {
        assert_ne!(share_key_of("192.0.2.7"), share_key_of("192.0.2.8"));
        assert_eq!(share_key_of("192.0.2.7"), ip("192.0.2.7").to_string());
        assert_eq!(ClientIp(None).share_key(), ClientIp(None).limiter_key());
        assert_ne!(ClientIp(None).share_key(), share_key_of("192.0.2.7"));
        assert_ne!(ClientIp(None).share_key(), share_key_of("2001:db8:1:2::1"));
    }
}
