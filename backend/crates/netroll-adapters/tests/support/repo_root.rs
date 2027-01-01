// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The checkout's root, for tests that read files outside `backend/`. Named by
//! `NETROLL_REPO_ROOT`, never found from `CARGO_MANIFEST_DIR`, because
//! cargo-mutants runs the tests in a copy of `backend/` alone.
#![allow(
    dead_code,
    reason = "included into several test binaries, and each uses a subset"
)]

use std::ffi::OsString;
use std::path::PathBuf;

/// The variable `scripts/dev-cargo.sh` and CI set to the checkout's root.
pub const REPO_ROOT_VAR: &str = "NETROLL_REPO_ROOT";

/// The checkout's root, from the environment; panics when it is unset or is
/// not a checkout, so a reader can never pass by reading nothing.
pub fn repo_root() -> PathBuf {
    repo_root_from(std::env::var_os(REPO_ROOT_VAR))
}

/// The checkout's root named by `value`; panics when it is unset, blank or not
/// a checkout.
pub fn repo_root_from(value: Option<OsString>) -> PathBuf {
    let root = value
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            panic!("{REPO_ROOT_VAR} is not set; run backend tests through scripts/dev-cargo.sh")
        });
    assert!(
        root.join("backend/Cargo.toml").is_file(),
        "{REPO_ROOT_VAR}={} is not a NetRoll checkout",
        root.display()
    );
    root
}

/// The text of `relative`, a path from the checkout's root.
pub fn read_repo_file(relative: &str) -> String {
    let path = repo_root().join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}
