// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The harness the API tests share. A test file declares `mod support;` and
//! imports by full path: a re-export here would be an unused import in every
//! binary that does not name it.
#![allow(
    dead_code,
    reason = "compiled into most test binaries, and each uses a subset"
)]

pub mod accounts;
pub mod app;
pub mod bot_mitigation;
pub mod callbook;
pub mod clock;
pub mod http;
pub mod log_capture;
pub mod mail;
pub mod nets;
pub mod security_headers;
pub mod source_scan;
pub mod staff;

// The adapter crate's own test files: one database helper serves both crates.
#[path = "../../../netroll-adapters/tests/support/postgres.rs"]
pub mod postgres;
#[path = "../../../netroll-adapters/tests/support/repo_root.rs"]
pub mod repo_root;
