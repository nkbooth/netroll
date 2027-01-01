// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! What an audit row says and how it is built. [`AuditAction`] is the closed set
//! of non-admin `action` verbs, so the review surface and the PII-free test
//! reason over a finite set; that property is caller discipline. An audited
//! write appends its row in its own transaction, so both commit or neither.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::admin::AdminCapability;
use crate::ports::identity::{DisableOutcome, ReenableOutcome};
use crate::ports::moderation::ResolveOutcome;

/// The CLOSED, finite set of non-admin security-audit actions.
///
/// One variant per consolidated event source: successful sign-in / session mint,
/// self sign-out, per-net role grant and revoke, and the account
/// self-deletion REQUEST — the actor-present, user-initiated event, never the
/// mechanical timer-driven hard-delete. The four platform-admin
/// actions keep their own closed vocabulary on
/// [`crate::admin::AdminCapability`]; together the two enums enumerate every
/// `action` the `audit_log` may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditAction {
    /// A successful authentication — a session was minted for the actor.
    SignedIn,
    /// A self-initiated sign-out (session revocation).
    SignedOut,
    /// The account holder requested deletion of their OWN account (the
    /// actor-present self-delete request; the later hard-delete finalize is a
    /// mechanical consequence and is NOT separately audited).
    AccountSelfDeleted,
    /// A per-net role was granted to an account.
    RoleGranted,
    /// A per-net role was revoked from an account.
    RoleRevoked,
    /// A net definition was created.
    NetCreated,
    /// A net definition's fields were changed. Recorded only when something
    /// ACTUALLY changed — a no-op save is not an event.
    NetUpdated,
    /// A net definition was archived (the owner-facing "delete").
    NetArchived,
    /// A net session was started by an operator.
    SessionStarted,
    /// A net session was closed BY AN OPERATOR. The presence-monitor's
    /// abandoned-session auto-close is actorless and is deliberately NOT
    /// recorded here — see the module doc.
    SessionClosed,
}

impl AuditAction {
    /// Every non-admin audit action — the finite closed set. The cross-source
    /// PII-free test enumerates this (∪ [`crate::admin::AdminCapability::EVERY`])
    /// to prove every produced `action` is a known, bounded verb.
    pub const EVERY: [AuditAction; 10] = [
        AuditAction::SignedIn,
        AuditAction::SignedOut,
        AuditAction::AccountSelfDeleted,
        AuditAction::RoleGranted,
        AuditAction::RoleRevoked,
        AuditAction::NetCreated,
        AuditAction::NetUpdated,
        AuditAction::NetArchived,
        AuditAction::SessionStarted,
        AuditAction::SessionClosed,
    ];

    /// The stable lowercase-kebab wire/audit spelling written as the `action`
    /// column on an `audit_log` entry. These values are PERMANENT — once
    /// written they are the historical record.
    pub fn as_str(self) -> &'static str {
        match self {
            AuditAction::SignedIn => "signed-in",
            AuditAction::SignedOut => "signed-out",
            AuditAction::AccountSelfDeleted => "account-self-deleted",
            AuditAction::RoleGranted => "role-granted",
            AuditAction::RoleRevoked => "role-revoked",
            AuditAction::NetCreated => "net-created",
            AuditAction::NetUpdated => "net-updated",
            AuditAction::NetArchived => "net-archived",
            AuditAction::SessionStarted => "session-started",
            AuditAction::SessionClosed => "session-closed",
        }
    }
}

/// One audit-log record to append. The value type is intentionally narrow so it
/// CANNOT carry a secret or PII: no email/token/credential field exists on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    /// The account that performed the action (an admin, for an admin action).
    pub actor_account_id: Uuid,
    /// Stable lowercase-kebab action verb (e.g. `disable-account`) — the
    /// [`crate::admin::AdminCapability::as_str`] spelling.
    pub action: String,
    /// What kind of thing was targeted (e.g. `account`, `abuse-report`).
    pub target_type: Option<String>,
    /// The targeted entity's id, when it has one.
    pub target_id: Option<Uuid>,
    /// Optional bounded, non-secret structured context. Never PII/secrets.
    pub metadata: Option<Value>,
    /// The net session this action happened IN, when it happened in one.
    ///
    /// Distinct from [`AuditEntry::target_id`], which is WHAT was acted on: a
    /// role grant targets the grantee ACCOUNT but occurs in a session. Without
    /// this, "everything that touched this session" would silently miss every
    /// role change.
    pub context_session_id: Option<Uuid>,
    /// The net definition this action concerns, when it concerns one.
    ///
    /// Set on session events too, so "everything that touched this net" reaches
    /// its sessions without the caller first knowing all of their ids.
    pub context_definition_id: Option<Uuid>,
}

/// WHAT an audited action acted on, and WHERE it happened.
///
/// The two are genuinely different questions and the admin object-filter needs
/// both: a role grant's TARGET is the grantee account, but it HAPPENED in a
/// session belonging to a net. Filtering by that net must reach it, which a
/// target alone can never do.
///
/// One struct rather than four positional parameters, because they are four
/// adjacent `Option`s of two types — silently swappable at every call-site,
/// and a swap would misfile a row rather than fail to compile.
#[derive(Debug, Clone, Copy, Default)]
pub struct AuditSubject {
    /// The kind of thing acted on (`account`, `net-definition`, …).
    pub target_type: Option<&'static str>,
    /// The id of the thing acted on.
    pub target_id: Option<Uuid>,
    /// The net session the action happened in, when it happened in one.
    pub session: Option<Uuid>,
    /// The net definition the action concerns, when it concerns one.
    pub definition: Option<Uuid>,
}

impl AuditSubject {
    /// An action with no specific target — the admin read surfaces.
    pub const NONE: Self = Self {
        target_type: None,
        target_id: None,
        session: None,
        definition: None,
    };

    /// An action on a target that is not a net or a session (an account, a
    /// report, or a session-less auth event).
    pub fn target(target_type: &'static str, target_id: Option<Uuid>) -> Self {
        Self {
            target_type: Some(target_type),
            target_id,
            ..Self::NONE
        }
    }

    /// An action on a net definition — target and net context are the same id.
    pub fn definition(id: Uuid) -> Self {
        Self {
            target_type: Some("net-definition"),
            target_id: Some(id),
            session: None,
            definition: Some(id),
        }
    }

    /// An action on a net session, carrying the net it belongs to so a
    /// net-filtered read reaches it without knowing the session id.
    pub fn session(session_id: Uuid, definition_id: Uuid) -> Self {
        Self {
            target_type: Some("net-session"),
            target_id: Some(session_id),
            session: Some(session_id),
            definition: Some(definition_id),
        }
    }

    /// An action on an ACCOUNT that happened inside a session — the role
    /// grant/revoke shape, where target and context deliberately differ.
    pub fn account_in_session(account_id: Uuid, session_id: Uuid, definition_id: Uuid) -> Self {
        Self {
            target_type: Some("account"),
            target_id: Some(account_id),
            session: Some(session_id),
            definition: Some(definition_id),
        }
    }
}

/// Builds one audit row: an audited write appends it inside its own
/// transaction, an admin view before the view is served.
///
/// `action` is a stable lowercase-kebab verb from a domain-owned CLOSED
/// vocabulary — [`crate::admin::AdminCapability::as_str`] for admin
/// actions or [`crate::audit::AuditAction::as_str`] for the
/// consolidated auth/role/deletion sources — never a scattered ad-hoc literal.
/// `metadata`, when present, MUST be bounded non-secret literals (booleans,
/// role kebab verbs, uuids, and field NAMES — never a field VALUE, which would
/// put user-authored text into the log); it never carries email, token, QRZ or
/// grid data. The caller hands the repo its injected `now` as the row's
/// timestamp, never the database clock.
pub fn audit_entry(
    actor: Uuid,
    action: &str,
    subject: AuditSubject,
    metadata: Option<serde_json::Value>,
) -> AuditEntry {
    AuditEntry {
        actor_account_id: actor,
        action: action.to_owned(),
        target_type: subject.target_type.map(|s| s.to_owned()),
        target_id: subject.target_id,
        metadata,
        context_session_id: subject.session,
        context_definition_id: subject.definition,
    }
}

/// The row of a session `actor` started: written only when it did start.
pub fn session_started(actor: Uuid, session_id: Uuid, definition_id: Uuid) -> AuditEntry {
    audit_entry(
        actor,
        AuditAction::SessionStarted.as_str(),
        AuditSubject::session(session_id, definition_id),
        None,
    )
}

/// The row of a net `owner` created. Ids only: a title is user-authored text.
pub fn net_created(owner: Uuid, definition_id: Uuid) -> AuditEntry {
    audit_entry(
        owner,
        AuditAction::NetCreated.as_str(),
        AuditSubject::definition(definition_id),
        None,
    )
}

/// The row of an account `admin` disabled, or found disabled already.
pub fn account_disabled(admin: Uuid, account_id: Uuid, outcome: DisableOutcome) -> AuditEntry {
    audit_entry(
        admin,
        AdminCapability::DisableAccount.as_str(),
        AuditSubject::target("account", Some(account_id)),
        Some(json!({ "newlyDisabled": outcome == DisableOutcome::Disabled })),
    )
}

/// The row of an account `admin` re-enabled, or found enabled already.
pub fn account_reenabled(admin: Uuid, account_id: Uuid, outcome: ReenableOutcome) -> AuditEntry {
    audit_entry(
        admin,
        AdminCapability::ReenableAccount.as_str(),
        AuditSubject::target("account", Some(account_id)),
        Some(json!({ "newlyReenabled": outcome == ReenableOutcome::Reenabled })),
    )
}

/// The row of an abuse report `admin` resolved, or found resolved already.
pub fn report_resolved(admin: Uuid, report_id: Uuid, outcome: ResolveOutcome) -> AuditEntry {
    audit_entry(
        admin,
        AdminCapability::ResolveReport.as_str(),
        AuditSubject::target("abuse-report", Some(report_id)),
        Some(json!({ "newlyResolved": outcome == ResolveOutcome::Resolved })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_audit_action_set_is_exactly_the_ten_consolidated_sources() {
        // The crux: the non-admin audit vocabulary is finite and closed.
        assert_eq!(AuditAction::EVERY.len(), 10);
        assert!(AuditAction::EVERY.contains(&AuditAction::SignedIn));
        assert!(AuditAction::EVERY.contains(&AuditAction::SignedOut));
        assert!(AuditAction::EVERY.contains(&AuditAction::AccountSelfDeleted));
        assert!(AuditAction::EVERY.contains(&AuditAction::RoleGranted));
        assert!(AuditAction::EVERY.contains(&AuditAction::RoleRevoked));
    }

    #[test]
    fn every_audit_action_has_a_distinct_stable_wire_spelling() {
        // Each action serializes to its own kebab `action` string; no two
        // collide (they are the actions this audit log records).
        let spellings: std::collections::HashSet<_> =
            AuditAction::EVERY.iter().map(|a| a.as_str()).collect();
        assert_eq!(
            spellings.len(),
            AuditAction::EVERY.len(),
            "audit action strings are distinct"
        );
    }

    #[test]
    fn the_wire_spellings_are_the_permanent_kebab_verbs() {
        // Pin the exact permanent spellings — these become historical audit
        // rows and must never drift.
        assert_eq!(AuditAction::SignedIn.as_str(), "signed-in");
        assert_eq!(AuditAction::SignedOut.as_str(), "signed-out");
        assert_eq!(
            AuditAction::AccountSelfDeleted.as_str(),
            "account-self-deleted"
        );
        assert_eq!(AuditAction::RoleGranted.as_str(), "role-granted");
        assert_eq!(AuditAction::RoleRevoked.as_str(), "role-revoked");
    }

    #[test]
    fn no_audit_action_spelling_collides_with_an_admin_capability_spelling() {
        // The two closed vocabularies partition the `audit_log.action` space;
        // an audit verb must never alias an admin capability verb.
        use crate::admin::AdminCapability;
        for action in AuditAction::EVERY {
            for cap in AdminCapability::EVERY {
                assert_ne!(
                    action.as_str(),
                    cap.as_str(),
                    "audit action and admin capability spellings must not collide"
                );
            }
        }
    }
}
