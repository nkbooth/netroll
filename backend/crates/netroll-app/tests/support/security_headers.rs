// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The one assertion the integration suites share for the security headers, so
//! suites that reach different surfaces cannot drift on what each must carry.

use axum::http::HeaderMap;

/// Asserts `headers` carries each app-owned hardening header exactly once,
/// with its fixed value; `surface` names the response in a failure.
pub fn assert_security_headers(headers: &HeaderMap, surface: &str) {
    for (name, expected) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "strict-origin-when-cross-origin"),
    ] {
        let values: Vec<_> = headers.get_all(name).iter().collect();
        assert_eq!(values, [expected], "{surface}: {name}");
    }
}
