// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The state's default outbound client refuses every send, so nothing leaves a
//! process that never installed one. Production must install the SSRF-safe
//! client, and no other test reaches `main`: these go red if the served state
//! loses it, rather than webhooks and lookups failing quietly after a deploy.

mod support;

use std::path::PathBuf;
use std::sync::Arc;

use netroll_app::state::AppState;
use netroll_domain::egress::{EgressError, EgressMethod, EgressRequest};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use support::mail::CapturingMailer;

fn unreachable_pool() -> PgPool {
    PgPoolOptions::new()
        .connect_lazy("postgres://x:x@127.0.0.1:1/x")
        .expect("a lazy pool parses its url without connecting")
}

// A denied IP literal: the SSRF-safe client refuses it by policy before any
// socket opens, so the probe needs no network and tells the two clients apart.
fn denied_literal() -> EgressRequest {
    EgressRequest {
        method: EgressMethod::Get,
        url: "https://127.0.0.1/".to_owned(),
        headers: Vec::new(),
        body: None,
    }
}

#[tokio::test]
async fn the_default_state_refuses_every_send() {
    let state = AppState::new(
        unreachable_pool(),
        Arc::new(CapturingMailer::default()),
        "http://localhost".into(),
    );
    let refused = state.delivery.egress.send(denied_literal()).await;
    assert!(
        matches!(refused, Err(EgressError::Transport(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn the_production_state_sends_through_the_ssrf_safe_client() {
    let state = AppState::for_production(
        unreachable_pool(),
        Arc::new(CapturingMailer::default()),
        "http://localhost".into(),
    )
    .expect("the SSRF-safe client builds");
    let refused = state.delivery.egress.send(denied_literal()).await;
    assert!(
        matches!(refused, Err(EgressError::BlockedAddress)),
        "{refused:?}"
    );
}

// Comment lines name the constructors in prose; only code lines count.
fn code_lines_calling(source: &str, call: &str) -> usize {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .filter(|line| line.contains(call))
        .count()
}

#[test]
fn main_serves_the_production_state() {
    let main =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/main.rs"))
            .expect("read src/main.rs");
    assert_eq!(
        code_lines_calling(&main, "AppState::for_production("),
        1,
        "main builds its state through the production constructor"
    );
    assert_eq!(
        code_lines_calling(&main, "AppState::new("),
        0,
        "main never builds the fail-closed default"
    );
}
