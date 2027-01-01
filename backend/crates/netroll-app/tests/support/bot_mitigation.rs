// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The secret a bot-mitigated app is given, and a form token a person would send.

use netroll_domain::bot_mitigation::issue_form_token;

use super::clock::wall_now_millis;

/// The secret as configuration carries it.
pub const BOT_SECRET_RAW: &str = "test-bot-mitigation-secret";
/// The same secret as the token functions take it.
pub const BOT_SECRET_BYTES: &[u8] = b"test-bot-mitigation-secret";

/// A form token issued five seconds ago: old enough to pass as a person's.
pub fn human_form_token() -> String {
    issue_form_token(BOT_SECRET_BYTES, wall_now_millis() - 5_000)
}
