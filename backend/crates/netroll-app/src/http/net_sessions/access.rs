// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Who may act on a session, for a handler: 404 before 403. The decision is
//! [`SessionAccess`](crate::use_cases::session_access::SessionAccess)'s.

use netroll_domain::authz::{Capability, Role};
use netroll_domain::ports::live::NetSessionRow;
use uuid::Uuid;

use super::reader::SessionReader;
use crate::http::problem::ApiError;
use crate::middleware::session::CurrentAccount;

impl SessionReader {
    /// Loads a session and enforces the object-level capability `cap`, preserving
    /// 404-before-403: 404 for an absent session, decided before authority, then 403
    /// when the resolved role lacks `cap`, so a non-owner cannot probe existence.
    ///
    /// The role is resolved server-side from the owner set and the session-scoped
    /// grant. A grant names exactly one session, so an account granted a role on a
    /// different session resolves to `Participant` here: cross-net isolation by
    /// construction.
    pub(crate) async fn authorize_session(
        &self,
        session_id: Uuid,
        current: CurrentAccount,
        cap: Capability,
    ) -> Result<NetSessionRow, ApiError> {
        let (session, _role) = self
            .authorize_session_role(session_id, current, cap)
            .await?;
        Ok(session)
    }

    /// Like [`Self::authorize_session`] but ALSO returns the resolved role, for a handler
    /// that makes a further field-level capability decision after the endpoint gate
    /// without a second storage read.
    pub(crate) async fn authorize_session_role(
        &self,
        session_id: Uuid,
        current: CurrentAccount,
        cap: Capability,
    ) -> Result<(NetSessionRow, Role), ApiError> {
        Ok(self
            .access
            .authorize_session_role(session_id, current.account_id, cap)
            .await?)
    }

    /// The shared authorization core: both storage reads that can 404 happen before
    /// any role decision. Also returns the definition's owner set, which
    /// `grant_role` needs to refuse a grant for a current owner.
    pub(super) async fn load_session_role(
        &self,
        session_id: Uuid,
        current: CurrentAccount,
    ) -> Result<(NetSessionRow, Role, Vec<Uuid>), ApiError> {
        Ok(self
            .access
            .load_session_role(session_id, current.account_id)
            .await?)
    }

    /// [`Self::authorize_session`] with `ViewConsole`, kept so existing callers keep an
    /// identical posture. New call sites pass their specific capability directly.
    pub(crate) async fn load_owned_session(
        &self,
        session_id: Uuid,
        current: CurrentAccount,
    ) -> Result<NetSessionRow, ApiError> {
        self.authorize_session(session_id, current, Capability::ViewConsole)
            .await
    }
}
