// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Who may act on a session: 404 before 403, decided server-side from the net's
//! owners and the stored grant.

use std::sync::Arc;

use netroll_domain::authz::{Capability, Role, can_manage_definition, role_has};
use netroll_domain::ports::live::{NetSessionRow, NetSessionStore, SessionRoleStore};
use netroll_domain::ports::nets::NetDefinitionStore;
use netroll_domain::ports::storage::StorageError;
use uuid::Uuid;

/// Why a session could not be loaded for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AccessError {
    /// There is no such session.
    #[error("session not found")]
    NotFound,
    /// The account's role lacks the capability.
    #[error("role lacks the capability")]
    Forbidden,
    /// A read failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// Loads a session and what an account may do in it.
#[derive(Clone)]
pub(crate) struct SessionAccess {
    pub(crate) net_sessions: Arc<dyn NetSessionStore + Send + Sync>,
    pub(crate) net_session_roles: Arc<dyn SessionRoleStore + Send + Sync>,
    pub(crate) net_definitions: Arc<dyn NetDefinitionStore + Send + Sync>,
}

/// Resolves the acting account's effective role: `Owner` if it is in the
/// definition owner set, else the granted role, else the `Participant` floor.
///
/// Pure over its inputs: [`SessionAccess::load_session_role`] performs the storage reads, so
/// the DECISION is a function of (owner set, grant, acting id) with no
/// client-trusted role.
pub(crate) fn resolve_role(
    owner_account_ids: &[Uuid],
    granted: Option<Role>,
    acting: Uuid,
) -> Role {
    if can_manage_definition(owner_account_ids, acting) {
        Role::Owner
    } else {
        granted.unwrap_or(Role::Participant)
    }
}

impl SessionAccess {
    /// Loads a session with no regard to who asks.
    pub(crate) async fn find(&self, session_id: Uuid) -> Result<NetSessionRow, AccessError> {
        self.net_sessions
            .find(session_id)
            .await?
            .ok_or(AccessError::NotFound)
    }

    /// The shared authorization core: both storage reads that can miss happen before
    /// any role decision. Also returns the definition's owner set, which granting a
    /// role needs to refuse a grant for a current owner.
    pub(crate) async fn load_session_role(
        &self,
        session_id: Uuid,
        account_id: Uuid,
    ) -> Result<(NetSessionRow, Role, Vec<Uuid>), AccessError> {
        let session = self.find(session_id).await?;
        // The FK guarantees the backing definition exists; a vanished one reads as
        // "session not found" rather than leaking a distinct signal.
        let def = self
            .net_definitions
            .find_by_id(session.definition_id)
            .await?
            .ok_or(AccessError::NotFound)?;
        let granted = self
            .net_session_roles
            .find_role(session_id, account_id)
            .await?;
        let role = resolve_role(&def.owner_account_ids, granted, account_id);
        Ok((session, role, def.owner_account_ids))
    }

    /// Loads a session for an account that must hold `cap` in it, preserving
    /// 404-before-403: an absent session is reported before authority, so a
    /// non-owner cannot probe existence.
    ///
    /// The role is resolved server-side from the owner set and the session-scoped
    /// grant. A grant names exactly one session, so an account granted a role on a
    /// different session resolves to `Participant` here: cross-net isolation by
    /// construction.
    pub(crate) async fn authorize_session_role(
        &self,
        session_id: Uuid,
        account_id: Uuid,
        cap: Capability,
    ) -> Result<(NetSessionRow, Role), AccessError> {
        let (session, role, _owner_account_ids) =
            self.load_session_role(session_id, account_id).await?;
        if !role_has(role, cap) {
            return Err(AccessError::Forbidden);
        }
        Ok((session, role))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::use_cases::fakes::{
        Call, DEFINITION, OWNER, Ports, SESSION, STRANGER, definition, fault, live_session,
    };

    #[tokio::test]
    async fn an_absent_session_is_not_found_before_anything_else_is_read() {
        let ports = Ports::new();
        ports.sessions.push(Ok(None));

        let answer = ports
            .access()
            .authorize_session_role(SESSION, STRANGER, Capability::SelfCheckIn)
            .await;

        assert_eq!(answer.unwrap_err(), AccessError::NotFound);
        assert_eq!(ports.calls(), [Call::FindSession(SESSION)]);
    }

    #[tokio::test]
    async fn a_session_whose_net_is_gone_is_not_found() {
        let ports = Ports::new();
        ports.sessions.push(Ok(Some(live_session())));
        ports.definitions.push(Ok(None));

        let answer = ports.access().load_session_role(SESSION, OWNER).await;

        assert_eq!(answer.unwrap_err(), AccessError::NotFound);
    }

    #[tokio::test]
    async fn the_role_is_the_owners_or_the_grant_or_the_floor() {
        for (account, granted, expected) in [
            (OWNER, None, Role::Owner),
            (OWNER, Some(Role::Relay), Role::Owner),
            (STRANGER, Some(Role::Logger), Role::Logger),
            (STRANGER, None, Role::Participant),
        ] {
            let ports = Ports::new();
            ports.authorizes_as(granted);

            let (session, role, owners) = ports
                .access()
                .load_session_role(SESSION, account)
                .await
                .expect("the session loads");

            assert_eq!((session, owners), (live_session(), vec![OWNER]));
            assert_eq!(role, expected, "{account} granted {granted:?}");
            assert_eq!(
                ports.calls(),
                [
                    Call::FindSession(SESSION),
                    Call::FindDefinition(DEFINITION),
                    Call::FindRole(SESSION, account)
                ],
                "the session's own net, and the grant of the acting account"
            );
        }
    }

    #[tokio::test]
    async fn a_role_without_the_capability_is_forbidden_and_one_with_it_is_not() {
        for (granted, allowed) in [(Role::Logger, true), (Role::Relay, false)] {
            let ports = Ports::new();
            ports.authorizes_as(Some(granted));

            let answer = ports
                .access()
                .authorize_session_role(SESSION, STRANGER, Capability::EditCheckIn)
                .await;

            let expected = if allowed {
                Ok((live_session(), granted))
            } else {
                Err(AccessError::Forbidden)
            };
            assert_eq!(answer, expected);
        }
    }

    #[tokio::test]
    async fn a_failure_of_any_of_the_three_reads_is_reported() {
        for failing in 0..3 {
            let ports = Ports::new();
            ports.sessions.push(match failing {
                0 => Err(fault()),
                _ => Ok(Some(live_session())),
            });
            ports.definitions.push(match failing {
                1 => Err(fault()),
                _ => Ok(Some(definition())),
            });
            ports.roles.push(match failing {
                2 => Err(fault()),
                _ => Ok(None),
            });

            let answer = ports.access().load_session_role(SESSION, OWNER).await;

            assert_eq!(answer.unwrap_err(), AccessError::Storage(fault()));
            assert_eq!(ports.calls().len(), failing + 1, "nothing is read after it");
        }
    }

    #[tokio::test]
    async fn a_plain_find_reads_the_session_and_no_role() {
        let ports = Ports::new();
        ports.sessions.push(Ok(Some(live_session())));
        ports.sessions.push(Ok(None));

        assert_eq!(ports.access().find(SESSION).await, Ok(live_session()));
        assert_eq!(
            ports.access().find(SESSION).await,
            Err(AccessError::NotFound)
        );
        let read = Call::FindSession(SESSION);
        assert_eq!(ports.calls(), [read.clone(), read]);
    }

    #[test]
    fn an_owner_in_the_set_always_resolves_to_owner_regardless_of_any_grant() {
        let owner = Uuid::now_v7();
        // Owner beats any granted staff role (Owner is the apex).
        assert_eq!(resolve_role(&[owner], None, owner), Role::Owner);
        assert_eq!(
            resolve_role(&[owner], Some(Role::Relay), owner),
            Role::Owner
        );
    }

    #[test]
    fn a_non_owner_with_a_grant_resolves_to_the_granted_role() {
        let owner = Uuid::now_v7();
        let staff = Uuid::now_v7();
        assert_eq!(
            resolve_role(&[owner], Some(Role::Logger), staff),
            Role::Logger
        );
    }

    #[test]
    fn a_non_owner_without_a_grant_resolves_to_the_participant_floor() {
        let owner = Uuid::now_v7();
        let stranger = Uuid::now_v7();
        assert_eq!(resolve_role(&[owner], None, stranger), Role::Participant);
    }
}
