// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The credentials and canned QRZ answers the callbook lookup tests share.

use base64::Engine;
use netroll_adapters::crypto::InstanceKek;
use netroll_domain::egress::EgressError;

/// The session key [`login_ok`] hands out; no log or answer may carry it.
pub const SESSION_KEY: &str = "SECRETKEY789ABCDEF";
/// The stored QRZ username; no log or answer may carry it.
pub const USERNAME: &str = "SECRETUSER123";
/// The stored QRZ password; no log or answer may carry it.
pub const PASSWORD: &str = "SECRETPASS456";

/// One scripted answer of a file's fake egress.
pub enum Reply {
    /// The remote answered with this status and body.
    Ok(u16, Vec<u8>),
    /// The request never got an answer.
    Err(EgressError),
}

/// The key-encryption key a test instance seals credentials with.
pub fn test_kek() -> InstanceKek {
    let b64 = base64::engine::general_purpose::STANDARD.encode([42u8; 32]);
    InstanceKek::from_base64(&b64).expect("32-byte test KEK")
}

/// QRZ accepts the login.
pub fn login_ok() -> Reply {
    Reply::Ok(
        200,
        format!(
            r#"<QRZDatabase version="1.34" xmlns="http://xmldata.qrz.com">
               <Session><Key>{SESSION_KEY}</Key></Session></QRZDatabase>"#
        )
        .into_bytes(),
    )
}

/// QRZ knows AA7BQ.
pub fn qrz_hit() -> Reply {
    Reply::Ok(
        200,
        format!(
            r#"<QRZDatabase xmlns="http://xmldata.qrz.com"><Callsign>
            <call>AA7BQ</call><fname>FRED</fname><name>LLOYD</name>
            <addr2>SCOTTSDALE</addr2><state>AZ</state><grid>DM32af</grid>
            </Callsign><Session><Key>{SESSION_KEY}</Key></Session></QRZDatabase>"#
        )
        .into_bytes(),
    )
}
