// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! What the application does for a request, apart from how the request arrived.
//! A use case authorizes, acts and publishes. It returns data and typed errors,
//! and names nothing of HTTP, SQL or a client's connection
//! (`tests/use_case_boundary.rs`).

pub(crate) mod add_check_in;
pub(crate) mod check_in_fields;
pub(crate) mod edit_check_in;
pub(crate) mod owner_socket;
pub(crate) mod session_access;
pub(crate) mod session_read;

#[cfg(test)]
mod fakes;
