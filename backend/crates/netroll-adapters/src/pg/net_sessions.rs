// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The `net_sessions` row: a definition frozen BY VALUE at start, plus the
//! projected lifecycle and control columns. Most writes are a guarded UPDATE
//! and an event append in ONE transaction — `create` is the exception, an
//! unguarded INSERT with nothing yet to append. The roster lives only in the
//! event log; the session never re-reads `net_definitions`.

use chrono::{DateTime, Utc};
use netroll_domain::arrange::{self};
use netroll_domain::audit::{AuditEntry, session_started};
use netroll_domain::authz::owns_check_in;
use netroll_domain::callsign::Callsign;
use netroll_domain::check_in::{CheckInSource, Location, Name, Note};
use netroll_domain::event::SessionEventBody;
use netroll_domain::fold::{ControlState, RosterOrderMode, SessionLifecycle, replay};
use netroll_domain::net::NetDefinition;
use netroll_domain::net::wire::kind_carries_frequency;
use netroll_domain::ports::live::{
    AddCheckInOutcome, ArrangeOutcome, ChangeFrequencyOutcome, CheckInEdit, CheckInEnrichment,
    ClaimControlOutcome, CloseOutcome, DefinitionSnapshot, EditCheckInOutcome, EnrichOutcome,
    HandoffOutcome, LiveSessionControl, ModerateApplied, ModerateOutcome, NetSessionRow,
    NetSessionStore, NewCheckIn, NoteOutcome, OrderModeOutcome, ReorderOutcome, ResumeOutcome,
    RollCallOutcome, SessionWriteStore, StallOutcome, StartOutcome, WorkedStationOutcome,
};
use netroll_domain::ports::storage::StorageFuture;
use netroll_domain::roll_call::{self, RollCallCommand};
use sqlx::PgPool;
use uuid::Uuid;

use super::decode::decode_error;
use super::fault::storage_error;
use super::roster_memory::{MergePolicy, upsert_roster_memory_in_tx};
use super::session_events::{append_in_tx, events_since_in_tx};
use super::{UnreplayableLog, millis_from_utc, utc_from_millis};

/// Whether a refused control write's session row is absent or merely
/// guard-mismatched.
enum ControlNoop {
    /// The row exists but the control guard did not match at write time.
    Present,
    /// No `net_sessions` row exists for the id.
    Missing,
}

/// The raw `net_sessions` row shape, shared by create/find so the decode lives
/// in one place.
struct SessionRowRaw {
    id: Uuid,
    definition_id: Uuid,
    definition_version: i32,
    definition_snapshot: serde_json::Value,
    lifecycle: String,
    started_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    control_state: String,
    active_ncs_account_id: Option<Uuid>,
    stalled_at_millis: Option<i64>,
    last_seq: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// The partial unique index enforcing check-in idempotency on
/// `(session_id, clientEventId)`. [`NetSessionRepo::add_check_in`] maps a
/// violation to [`AddCheckInOutcome::Duplicate`].
const CHECKIN_CLIENT_EVENT_ID_IDEMPOTENCY_INDEX: &str =
    "session_events_checkin_client_event_id_idempotent";

/// Maps a snapshot this version can no longer read to a DISTINGUISHABLE decode
/// error. Its own error type is the whole point: `storage_error` downcasts to
/// it, so this failure cannot be swallowed into the generic `/errors/internal`
/// 500. An operator must be TOLD the log is gone, not told to try again forever.
fn unreplayable_log(what: &'static str) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(UnreplayableLog { what }))
}

/// Decodes a stored snapshot, distinguishing the ONE permanently unreadable
/// shape — an object with **no `connections` key** — from every other decode
/// failure (a hand-edited row, a writer regression, a snapshot a NEWER deploy
/// wrote that a rollback is now reading), which answers as a plain decode
/// error. `/errors/unreplayable-log` tells the operator nothing will bring it
/// back; for a row that a roll-forward would restore, that is a confident
/// wrong answer.
fn snapshot_from(value: serde_json::Value) -> Result<DefinitionSnapshot, sqlx::Error> {
    let predates_the_connection_set = value
        .as_object()
        .is_some_and(|object| !object.contains_key("connections"));
    serde_json::from_value(value).map_err(|_| {
        if predates_the_connection_set {
            unreplayable_log("net_sessions.definition_snapshot")
        } else {
            decode_error("net_sessions", "definition_snapshot")
        }
    })
}

/// Decodes the stored `lifecycle` text; an unknown value is only reachable via
/// a non-Rust writer.
fn lifecycle_from(value: &str) -> Result<SessionLifecycle, sqlx::Error> {
    match value {
        "scheduled" => Ok(SessionLifecycle::Scheduled),
        "live" => Ok(SessionLifecycle::Live),
        "closed" => Ok(SessionLifecycle::Closed),
        _ => Err(decode_error("net_sessions", "lifecycle")),
    }
}

/// Decodes the stored `control_state` text; an unknown value is only reachable
/// via a non-Rust writer.
fn control_state_from(value: &str) -> Result<ControlState, sqlx::Error> {
    match value {
        "active" => Ok(ControlState::Active),
        "stalled" => Ok(ControlState::Stalled),
        _ => Err(decode_error("net_sessions", "control_state")),
    }
}

impl SessionRowRaw {
    fn into_row(self) -> Result<NetSessionRow, sqlx::Error> {
        Ok(NetSessionRow {
            id: self.id,
            definition_id: self.definition_id,
            definition_version: self.definition_version,
            definition_snapshot: snapshot_from(self.definition_snapshot)?,
            lifecycle: lifecycle_from(&self.lifecycle)?,
            started_at_millis: self.started_at.map(millis_from_utc),
            closed_at_millis: self.closed_at.map(millis_from_utc),
            control_state: control_state_from(&self.control_state)?,
            active_ncs_account_id: self.active_ncs_account_id,
            stalled_at_millis: self.stalled_at_millis.map(|m| m as u64),
            last_seq: self.last_seq,
            created_at_millis: millis_from_utc(self.created_at),
            updated_at_millis: millis_from_utc(self.updated_at),
        })
    }
}

// Two distinct refusals occur INSIDE the same INSERT statement. The `WHERE
// EXISTS (… archived_at IS NULL)` subquery is evaluated by Postgres at statement
// execution time, so an archive that committed after the handler's unlocked
// pre-flight read is observed here. The partial unique index
// `net_sessions_one_live_per_definition` rejects a second live session.
enum CreateOutcome {
    Created(Box<NetSessionRow>),
    DefinitionArchived,
    AlreadyLive,
}

// Shared by `create` and `start` so the row INSERT commits atomically with the
// first event append. Both guards are evaluated by Postgres in this ONE
// statement; no `SELECT … FOR UPDATE` round trip is needed to close either race.
async fn create_in_tx(
    conn: &mut sqlx::PgConnection,
    definition: &NetDefinition,
    started_at_millis: u64,
    active_ncs_account_id: Option<Uuid>,
) -> Result<CreateOutcome, sqlx::Error> {
    let now = utc_from_millis(started_at_millis);
    let id = Uuid::now_v7();
    let snapshot = serde_json::to_value(DefinitionSnapshot::from_definition(definition))
        .expect("definition snapshot serializes");

    let result = sqlx::query_as!(
        SessionRowRaw,
        "INSERT INTO net_sessions
            (id, definition_id, definition_version, definition_snapshot,
             lifecycle, started_at, active_ncs_account_id,
             last_seq, created_at, updated_at)
         SELECT $1, $2, $3, $4, 'live', $5, $6, 0, $5, $5
         WHERE EXISTS (
             SELECT 1 FROM net_definitions WHERE id = $2 AND archived_at IS NULL
         )
         RETURNING id, definition_id, definition_version, definition_snapshot,
                   lifecycle, started_at, closed_at,
                   control_state, active_ncs_account_id, stalled_at_millis, last_seq,
                   created_at, updated_at",
        id,
        definition.id,
        definition.definition_version,
        snapshot,
        now,
        active_ncs_account_id,
    )
    .fetch_optional(&mut *conn)
    .await;

    match result {
        Ok(Some(row)) => Ok(CreateOutcome::Created(Box::new(row.into_row()?))),
        Ok(None) => Ok(CreateOutcome::DefinitionArchived),
        Err(err) => {
            let is_already_live = err.as_database_error().and_then(|e| e.constraint())
                == Some("net_sessions_one_live_per_definition");
            if is_already_live {
                Ok(CreateOutcome::AlreadyLive)
            } else {
                Err(err)
            }
        }
    }
}

// The `AND lifecycle = 'live'` guard, re-evaluated by Postgres at UPDATE time,
// is what stops two concurrent closes from both appending `session.closed`: the
// loser matches zero rows once the winner has committed.
async fn mark_closed_in_tx(
    conn: &mut sqlx::PgConnection,
    session_id: Uuid,
    closed_at_millis: u64,
) -> Result<bool, sqlx::Error> {
    let closed = utc_from_millis(closed_at_millis);
    let result = sqlx::query!(
        "UPDATE net_sessions SET lifecycle = 'closed', closed_at = $2, updated_at = $2
         WHERE id = $1 AND lifecycle = 'live'",
        session_id,
        closed,
    )
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

// A frequency belongs to a CONNECTION in the frozen snapshot, so there is no
// projection column to write: this `updated_at`-only UPDATE exists to take the
// row lock and re-evaluate the live/active predicate at write time, which is
// what keeps a `frequency.changed` from landing past a close or a stall.
async fn guard_frequency_change_in_tx(
    conn: &mut sqlx::PgConnection,
    session_id: Uuid,
    at_millis: u64,
) -> Result<bool, sqlx::Error> {
    let at = utc_from_millis(at_millis);
    let result = sqlx::query!(
        "UPDATE net_sessions SET updated_at = $2
         WHERE id = $1 AND lifecycle = 'live' AND control_state = 'active'",
        session_id,
        at,
    )
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

// The roster has no projection column, so this `updated_at`-only UPDATE exists
// to take the row lock and re-evaluate the live/active predicate at write time;
// a write racing a close or a stall loses here, not at the caller's unlocked
// pre-check. `RETURNING definition_id` hands back the roster-memory scope key
// under the SAME lock, so memory can never be keyed to a definition the
// committed check-in did not belong to. `None` ⇒ not live (or absent).
async fn guard_live_in_tx(
    conn: &mut sqlx::PgConnection,
    session_id: Uuid,
    at_millis: u64,
) -> Result<Option<Uuid>, sqlx::Error> {
    let at = utc_from_millis(at_millis);
    let row = sqlx::query!(
        "UPDATE net_sessions SET updated_at = $2
         WHERE id = $1 AND lifecycle = 'live' AND control_state = 'active'
         RETURNING definition_id",
        session_id,
        at,
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|r| r.definition_id))
}

/// Postgres repository for `net_sessions`.
#[derive(Clone)]
pub struct NetSessionRepo {
    pool: PgPool,
}

impl NetSessionRepo {
    /// Wraps the shared connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Creates a live session row with no events. An archived definition, or
    /// one that already has a live session, surfaces as
    /// `Err(sqlx::Error::RowNotFound)`; callers that need the refusal reason or
    /// an atomic founding event use [`NetSessionRepo::start`].
    pub async fn create(
        &self,
        definition: &NetDefinition,
        started_at_millis: u64,
    ) -> Result<NetSessionRow, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let row = match create_in_tx(&mut tx, definition, started_at_millis, None).await? {
            CreateOutcome::Created(row) => *row,
            CreateOutcome::DefinitionArchived | CreateOutcome::AlreadyLive => {
                tx.rollback().await?;
                return Err(sqlx::Error::RowNotFound);
            }
        };
        tx.commit().await?;
        Ok(row)
    }

    /// Starts a session ATOMICALLY: the row INSERT and the first
    /// `session.started` append commit in ONE transaction, or neither does, so
    /// a live session can never exist without its founding event. The starter
    /// is recorded as the initial active NCS in the same INSERT, and
    /// `ncs_callsign` is stored on the event as net control's name.
    pub async fn start(
        &self,
        definition: &NetDefinition,
        actor_id: Option<Uuid>,
        ncs_callsign: Option<&Callsign>,
        started_at_millis: u64,
    ) -> Result<StartOutcome, sqlx::Error> {
        self.start_audited(
            definition,
            actor_id,
            ncs_callsign,
            started_at_millis,
            |_| None,
        )
        .await
    }

    /// [`Self::start`], appending the audit row `audit` builds from the new
    /// session's id inside the same transaction. A refused start writes none.
    pub async fn start_audited(
        &self,
        definition: &NetDefinition,
        actor_id: Option<Uuid>,
        ncs_callsign: Option<&Callsign>,
        started_at_millis: u64,
        audit: impl FnOnce(Uuid) -> Option<AuditEntry>,
    ) -> Result<StartOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let mut row = match create_in_tx(&mut tx, definition, started_at_millis, actor_id).await? {
            CreateOutcome::Created(row) => row,
            CreateOutcome::DefinitionArchived => {
                tx.rollback().await?;
                return Ok(StartOutcome::DefinitionArchived);
            }
            CreateOutcome::AlreadyLive => {
                tx.rollback().await?;
                return Ok(StartOutcome::AlreadyLive);
            }
        };
        let body = SessionEventBody::SessionStarted {
            definition_id: row.definition_id,
            definition_version: row.definition_version,
            ncs_callsign: ncs_callsign.cloned(),
        };
        let event = append_in_tx(&mut tx, row.id, &body, actor_id, started_at_millis).await?;
        super::audit_log::append_some_in(&mut tx, audit(row.id), started_at_millis).await?;
        tx.commit().await?;
        // The append advanced the counter; the returned row must match the
        // persisted state.
        row.last_seq = event.seq as i64;
        Ok(StartOutcome::Started(row))
    }

    /// Closes a session ATOMICALLY: the guarded projection flip and the
    /// `session.closed` append commit in ONE transaction, or neither does. The
    /// flip is checked FIRST, so a losing race never produces a phantom event.
    /// `closed_at_millis` is the caller's already-clamped instant.
    pub async fn close(
        &self,
        session_id: Uuid,
        closed_at_millis: u64,
        actor_id: Option<Uuid>,
    ) -> Result<CloseOutcome, sqlx::Error> {
        self.close_audited(session_id, closed_at_millis, actor_id, None)
            .await
    }

    /// [`Self::close`], appending `audit` at the close instant in the same
    /// transaction when the session closed. A refused close writes none.
    pub async fn close_audited(
        &self,
        session_id: Uuid,
        closed_at_millis: u64,
        actor_id: Option<Uuid>,
        audit: Option<AuditEntry>,
    ) -> Result<CloseOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if !mark_closed_in_tx(&mut tx, session_id, closed_at_millis).await? {
            // Distinguish "never existed" from "no longer live" without appending.
            let exists = sqlx::query!(
                "SELECT 1 as one FROM net_sessions WHERE id = $1",
                session_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            tx.rollback().await?;
            return Ok(if exists {
                CloseOutcome::NotLive
            } else {
                CloseOutcome::Missing
            });
        }
        let event = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::SessionClosed,
            actor_id,
            closed_at_millis,
        )
        .await?;
        // The delivery legs are planned INSIDE this transaction, so there is no
        // instant at which the session is closed and nothing durable records
        // that a summary is owed; an enqueue after `commit()` leaves exactly
        // that window, and a restart inside it loses the summary silently.
        super::delivery_jobs::plan_in_tx(&mut tx, session_id, closed_at_millis).await?;
        super::audit_log::append_some_in(&mut tx, audit, closed_at_millis).await?;
        tx.commit().await?;
        Ok(CloseOutcome::Closed(event))
    }

    /// Changes ONE snapshot connection's operating frequency on a LIVE session
    /// ATOMICALLY: the guarded live-gate and the `frequency.changed` append
    /// commit in ONE transaction, or neither does.
    ///
    /// `connection_id` is resolved against the session's OWN frozen snapshot,
    /// not the definition: the two may legitimately differ on the night, and a
    /// frequency written against an id this session never froze would be
    /// invisible on every surface, because every one renders the snapshot's set.
    pub async fn change_frequency(
        &self,
        session_id: Uuid,
        connection_id: Uuid,
        operating_frequency_hz: i64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<ChangeFrequencyOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if !guard_frequency_change_in_tx(&mut tx, session_id, at_millis).await? {
            let exists = sqlx::query!(
                "SELECT 1 as one FROM net_sessions WHERE id = $1",
                session_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            tx.rollback().await?;
            return Ok(if exists {
                ChangeFrequencyOutcome::NotLive
            } else {
                ChangeFrequencyOutcome::Missing
            });
        }
        // The KIND comes back with the membership answer, not as a second probe:
        // "is this connection on the session" and "is it a thing a frequency
        // belongs to" are one decision about one stored element, and two reads
        // could disagree about which element they looked at.
        let kind = sqlx::query_scalar!(
            r#"SELECT c->>'kind' AS "kind?"
                 FROM net_sessions ns,
                      jsonb_array_elements(ns.definition_snapshot->'connections') AS c
                WHERE ns.id = $1 AND c->>'id' = $2::text
                LIMIT 1"#,
            session_id,
            connection_id.to_string(),
        )
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
        let Some(kind) = kind else {
            tx.rollback().await?;
            return Ok(ChangeFrequencyOutcome::ConnectionUnknown);
        };
        if !kind_carries_frequency(&kind) {
            tx.rollback().await?;
            return Ok(ChangeFrequencyOutcome::ConnectionCarriesNoFrequency);
        }
        let event = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::FrequencyChanged {
                connection_id,
                operating_frequency_hz,
            },
            actor_id,
            at_millis,
        )
        .await?;
        tx.commit().await?;
        Ok(ChangeFrequencyOutcome::Changed(event))
    }

    /// Adds a check-in to a LIVE session ATOMICALLY: the row-locking live-gate
    /// and the `checkin.added` append commit in ONE transaction, or neither
    /// does. A SELF check-in also re-checks, inside this same transaction, the
    /// session's blocklist and whether the account already holds a self check-in;
    /// see [`AddCheckInOutcome::AccountBlocked`] and
    /// [`AddCheckInOutcome::Duplicate`]. Do NOT append via the unguarded
    /// [`super::session_events::SessionEventLog::append`]: its bare
    /// `UPDATE … last_seq WHERE id` has no lifecycle guard.
    pub async fn add_check_in(
        &self,
        check_in: NewCheckIn<'_>,
    ) -> Result<AddCheckInOutcome, sqlx::Error> {
        let NewCheckIn {
            session_id,
            callsign,
            check_in_id,
            client_event_id,
            signal_report,
            staying,
            name,
            location,
            grid,
            source,
            via,
            relayed_by,
            added_by_callsign,
            actor_id,
            at_millis,
        } = check_in;
        let mut tx = self.pool.begin().await?;
        let definition_id = match guard_live_in_tx(&mut tx, session_id, at_millis).await? {
            Some(definition_id) => definition_id,
            None => {
                let exists = sqlx::query!(
                    "SELECT 1 as one FROM net_sessions WHERE id = $1",
                    session_id
                )
                .fetch_optional(&mut *tx)
                .await?
                .is_some();
                tx.rollback().await?;
                return Ok(if exists {
                    AddCheckInOutcome::NotLive
                } else {
                    AddCheckInOutcome::Missing
                });
            }
        };

        // The handler's own checks read an out-of-transaction fold, so a block or
        // a rival self check-in committed in the gap would slip through;
        // re-folding on this row-locked connection closes both races.
        let folded = replay(&events_since_in_tx(&mut tx, session_id).await?, 0);
        if source == CheckInSource::SelfService
            && let Some(acting) = actor_id
            && folded.blocked_account_ids.contains(&acting)
        {
            tx.rollback().await?;
            return Ok(AddCheckInOutcome::AccountBlocked);
        }
        // The index on `clientEventId` cannot refuse this: two tabs mint two ids.
        // Staff may log one callsign any number of times, so only self is held to
        // one.
        if source == CheckInSource::SelfService
            && let Some(acting) = actor_id
            && folded
                .roster
                .iter()
                .any(|entry| owns_check_in(entry.source, entry.added_by, acting))
        {
            tx.rollback().await?;
            return Ok(AddCheckInOutcome::Duplicate);
        }

        let event = match append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::CheckinAdded {
                check_in_id,
                callsign: callsign.clone(),
                client_event_id,
                signal_report: signal_report.cloned(),
                staying,
                name: name.cloned(),
                location: location.cloned(),
                grid: grid.cloned(),
                source,
                via: via.cloned(),
                relayed_by: relayed_by.cloned(),
                added_by_callsign: added_by_callsign.cloned(),
            },
            actor_id,
            at_millis,
        )
        .await
        {
            Ok(event) => event,
            Err(err) => {
                // The failed append aborted the transaction and reverted the
                // in-txn `last_seq` bump, so the log stays gapless and the
                // original check-in stands.
                let is_duplicate = err.as_database_error().and_then(|e| e.constraint())
                    == Some(CHECKIN_CLIENT_EVENT_ID_IDEMPOTENCY_INDEX);
                tx.rollback().await?;
                if is_duplicate {
                    return Ok(AddCheckInOutcome::Duplicate);
                }
                return Err(err);
            }
        };
        // In the same transaction, so memory never diverges from the log.
        // `PreserveOnNull`: a callsign-only add must not erase a previously
        // remembered name/location. The edit path uses the opposite policy.
        upsert_roster_memory_in_tx(
            &mut tx,
            definition_id,
            callsign.as_str(),
            name.map(Name::as_str),
            location.map(Location::as_str),
            at_millis,
            MergePolicy::PreserveOnNull,
        )
        .await?;
        tx.commit().await?;
        Ok(AddCheckInOutcome::Added(event))
    }

    /// Edits a roster entry ATOMICALLY behind the live-gate AND a version CAS.
    /// The row lock serializes concurrent same-session appends, so comparing
    /// the entry's current fold version to `expected_version` cannot interleave
    /// with another edit.
    pub async fn edit_check_in(
        &self,
        edit: CheckInEdit<'_>,
    ) -> Result<EditCheckInOutcome, sqlx::Error> {
        let CheckInEdit {
            session_id,
            check_in_id,
            expected_version,
            callsign,
            name,
            location,
            grid,
            signal_report,
            staying,
            precedence,
            traffic,
            notes,
            public_note,
            via,
            relayed_by,
            actor_id,
            at_millis,
        } = edit;
        self.apply_guarded_check_in_edit(
            session_id,
            check_in_id,
            expected_version,
            SessionEventBody::CheckinUpdated {
                check_in_id,
                callsign: callsign.clone(),
                name: name.cloned(),
                location: location.cloned(),
                grid: grid.cloned(),
                signal_report: signal_report.cloned(),
                staying,
                precedence,
                traffic,
                notes: notes.cloned(),
                public_note: public_note.cloned(),
                via: via.cloned(),
                relayed_by: relayed_by.cloned(),
            },
            actor_id,
            at_millis,
        )
        .await
    }

    /// Removes (tombstones) a roster entry ATOMICALLY behind the same live-gate
    /// and version CAS as [`NetSessionRepo::edit_check_in`]. The fold drops the
    /// row; the append-only log retains the `checkin.removed` tombstone.
    pub async fn remove_check_in(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        expected_version: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<EditCheckInOutcome, sqlx::Error> {
        self.apply_guarded_check_in_edit(
            session_id,
            check_in_id,
            expected_version,
            SessionEventBody::CheckinRemoved { check_in_id },
            actor_id,
            at_millis,
        )
        .await
    }

    // The version read runs on the SAME connection the live-gate row-locked, so
    // the compare-and-append is atomic.
    async fn apply_guarded_check_in_edit(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        expected_version: u64,
        body: SessionEventBody,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<EditCheckInOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let definition_id = match guard_live_in_tx(&mut tx, session_id, at_millis).await? {
            Some(definition_id) => definition_id,
            None => {
                let exists = sqlx::query!(
                    "SELECT 1 as one FROM net_sessions WHERE id = $1",
                    session_id
                )
                .fetch_optional(&mut *tx)
                .await?
                .is_some();
                tx.rollback().await?;
                return Ok(if exists {
                    EditCheckInOutcome::NotLive
                } else {
                    EditCheckInOutcome::Missing
                });
            }
        };

        // An absent entry (already removed, or never existed) can never match,
        // so it is a stale-version refusal.
        let events = events_since_in_tx(&mut tx, session_id).await?;
        let folded = replay(&events, 0);
        let current_version = folded
            .roster
            .iter()
            .find(|entry| entry.check_in_id == check_in_id)
            .map(|entry| entry.version);
        if current_version != Some(expected_version) {
            tx.rollback().await?;
            return Ok(EditCheckInOutcome::StaleVersion);
        }

        let event = append_in_tx(&mut tx, session_id, &body, actor_id, at_millis).await?;
        // A `checkin.removed` is a tombstone, not an identity statement, so it
        // never writes memory. `ReplaceOnNull`, unlike the add path: an edit
        // carries the FULL post-edit field set, so a deliberately blanked
        // Name/Location must overwrite the memory too, not be preserved forever.
        if let SessionEventBody::CheckinUpdated {
            callsign,
            name,
            location,
            ..
        } = &body
        {
            upsert_roster_memory_in_tx(
                &mut tx,
                definition_id,
                callsign.as_str(),
                name.as_ref().map(Name::as_str),
                location.as_ref().map(Location::as_str),
                at_millis,
                MergePolicy::ReplaceOnNull,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(EditCheckInOutcome::Applied(event))
    }

    /// Disciplinary remove, and optional account block, of a disruptive station
    /// ATOMICALLY behind the same live-gate + version CAS as
    /// [`NetSessionRepo::remove_check_in`]. When `block` is `true` but the
    /// target is account-less, it appends NOTHING and returns
    /// [`ModerateOutcome::NothingToBlock`]: the removal must not partially
    /// succeed. The block is keyed on the entry's resolved account id, NEVER a
    /// client-supplied id or the callsign string.
    pub async fn moderate_check_in(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        block: bool,
        expected_version: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<ModerateOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if guard_live_in_tx(&mut tx, session_id, at_millis)
            .await?
            .is_none()
        {
            let exists = sqlx::query!(
                "SELECT 1 as one FROM net_sessions WHERE id = $1",
                session_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            tx.rollback().await?;
            return Ok(if exists {
                ModerateOutcome::NotLive
            } else {
                ModerateOutcome::Missing
            });
        }

        // An absent entry can never match the version, so it is a stale-version
        // refusal.
        let events = events_since_in_tx(&mut tx, session_id).await?;
        let folded = replay(&events, 0);
        let target = folded
            .roster
            .iter()
            .find(|entry| entry.check_in_id == check_in_id);
        let (current_version, block_account_id) = match target {
            Some(entry) => {
                // A staff-logged, account-less entry has nothing to key a block on.
                let account = if entry.source == CheckInSource::SelfService {
                    entry.added_by
                } else {
                    None
                };
                (Some(entry.version), account)
            }
            None => (None, None),
        };
        if current_version != Some(expected_version) {
            tx.rollback().await?;
            return Ok(ModerateOutcome::StaleVersion);
        }

        if block && block_account_id.is_none() {
            tx.rollback().await?;
            return Ok(ModerateOutcome::NothingToBlock);
        }

        let removed = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::CheckinRemoved { check_in_id },
            actor_id,
            at_millis,
        )
        .await?;

        // Matched rather than `.expect()`-unwrapped, so a future refactor of the
        // guard above degrades to a silent no-block instead of a
        // mid-transaction panic.
        let blocked = match (block, block_account_id) {
            (true, Some(account_id)) => {
                let event = append_in_tx(
                    &mut tx,
                    session_id,
                    &SessionEventBody::StationBlocked { account_id },
                    actor_id,
                    at_millis,
                )
                .await?;
                Some(event)
            }
            _ => None,
        };

        tx.commit().await?;
        Ok(ModerateOutcome::Applied(Box::new(ModerateApplied {
            removed,
            blocked,
        })))
    }

    /// Reorders the roster by precedence ATOMICALLY behind the live-gate, in ONE
    /// transaction so the order the event records is consistent with the log it
    /// was computed from. Appends what
    /// [`netroll_domain::arrange::plan_precedence`] plans: a `roster.arranged`
    /// with `arranged: false`, which clears an arrangement. Records the plain
    /// precedence order in every mode:
    /// under [`RosterOrderMode::WorkedSink`] the view partitions it on read, so
    /// precedence holds WITHIN each group and a sunk order never enters the base.
    pub async fn reorder_roster(
        &self,
        session_id: Uuid,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<ReorderOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if guard_live_in_tx(&mut tx, session_id, at_millis)
            .await?
            .is_none()
        {
            let exists = sqlx::query!(
                "SELECT 1 as one FROM net_sessions WHERE id = $1",
                session_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            tx.rollback().await?;
            return Ok(if exists {
                ReorderOutcome::NotLive
            } else {
                ReorderOutcome::Missing
            });
        }

        let events = events_since_in_tx(&mut tx, session_id).await?;
        let folded = replay(&events, 0);
        let Some(body) = arrange::plan_precedence(&folded) else {
            tx.rollback().await?;
            return Ok(ReorderOutcome::NoOp);
        };

        let event = append_in_tx(&mut tx, session_id, &body, actor_id, at_millis).await?;
        tx.commit().await?;
        Ok(ReorderOutcome::Reordered(event))
    }

    /// Records net control's arrangement of the base order ATOMICALLY behind the
    /// live-gate: replays the log under the row lock, asks
    /// [`netroll_domain::arrange::plan_arrangement`], and appends at most one
    /// `roster.arranged`. A refusal or no-op rolls back and appends nothing.
    pub async fn arrange_roster(
        &self,
        session_id: Uuid,
        order: &[Uuid],
        expected_order_seq: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<ArrangeOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if guard_live_in_tx(&mut tx, session_id, at_millis)
            .await?
            .is_none()
        {
            let exists = sqlx::query!(
                "SELECT 1 as one FROM net_sessions WHERE id = $1",
                session_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            tx.rollback().await?;
            return Ok(if exists {
                ArrangeOutcome::NotLive
            } else {
                ArrangeOutcome::Missing
            });
        }

        let events = events_since_in_tx(&mut tx, session_id).await?;
        let folded = replay(&events, 0);
        let body = match arrange::plan_arrangement(&folded, expected_order_seq, order) {
            Ok(Some(body)) => body,
            Ok(None) => {
                tx.rollback().await?;
                return Ok(ArrangeOutcome::NoOp);
            }
            Err(refusal) => {
                tx.rollback().await?;
                return Ok(ArrangeOutcome::Refused(refusal));
            }
        };
        let event = append_in_tx(&mut tx, session_id, &body, actor_id, at_millis).await?;
        tx.commit().await?;
        Ok(ArrangeOutcome::Arranged(event))
    }

    /// Moves the working-station cursor ATOMICALLY behind the live-gate,
    /// mirroring [`NetSessionRepo::reorder_roster`]. Appends exactly the one
    /// event in every ordering mode; under [`RosterOrderMode::WorkedSink`] the
    /// entry the cursor left sinks only in the view.
    ///
    /// `expected_roll_seq`, when `Some`, is the roll-call commands' stale check:
    /// a mismatch is [`WorkedStationOutcome::StaleCursor`]. `None` skips it.
    pub async fn set_worked_station(
        &self,
        session_id: Uuid,
        check_in_id: Option<Uuid>,
        expected_roll_seq: Option<u64>,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<WorkedStationOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if guard_live_in_tx(&mut tx, session_id, at_millis)
            .await?
            .is_none()
        {
            let exists = sqlx::query!(
                "SELECT 1 as one FROM net_sessions WHERE id = $1",
                session_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            tx.rollback().await?;
            return Ok(if exists {
                WorkedStationOutcome::NotLive
            } else {
                WorkedStationOutcome::Missing
            });
        }

        let events = events_since_in_tx(&mut tx, session_id).await?;
        let folded = replay(&events, 0);
        // Before the roster and no-op checks: an operator acting on a stale view
        // is told so even when the target is already where they think.
        if expected_roll_seq.is_some_and(|expected| expected != folded.roll_seq) {
            tx.rollback().await?;
            return Ok(WorkedStationOutcome::StaleCursor);
        }
        if let Some(id) = check_in_id
            && !folded.roster.iter().any(|e| e.check_in_id == id)
        {
            tx.rollback().await?;
            return Ok(WorkedStationOutcome::UnknownCheckIn);
        }
        if folded.working_check_in_id == check_in_id {
            tx.rollback().await?;
            return Ok(WorkedStationOutcome::NoOp);
        }

        let event = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::StationWorkedSet { check_in_id },
            actor_id,
            at_millis,
        )
        .await?;
        tx.commit().await?;
        Ok(WorkedStationOutcome::Set(event))
    }

    /// Applies one roll-call command ATOMICALLY behind the live-gate: replays
    /// the log under the row lock, asks [`netroll_domain::roll_call::plan`],
    /// and appends every planned event at consecutive `seq`s in ONE transaction,
    /// or nothing. Never appends a worked-sink permutation.
    pub async fn roll_call(
        &self,
        session_id: Uuid,
        command: &RollCallCommand,
        expected_roll_seq: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<RollCallOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if guard_live_in_tx(&mut tx, session_id, at_millis)
            .await?
            .is_none()
        {
            let exists = sqlx::query!(
                "SELECT 1 as one FROM net_sessions WHERE id = $1",
                session_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            tx.rollback().await?;
            return Ok(if exists {
                RollCallOutcome::NotLive
            } else {
                RollCallOutcome::Missing
            });
        }

        let events = events_since_in_tx(&mut tx, session_id).await?;
        let folded = replay(&events, 0);
        let bodies = match roll_call::plan(&folded, expected_roll_seq, command) {
            Ok(bodies) => bodies,
            Err(refusal) => {
                tx.rollback().await?;
                return Ok(RollCallOutcome::Refused(refusal));
            }
        };
        let mut appended = Vec::with_capacity(bodies.len());
        for body in &bodies {
            appended.push(append_in_tx(&mut tx, session_id, body, actor_id, at_millis).await?);
        }
        tx.commit().await?;
        Ok(RollCallOutcome::Applied(appended))
    }

    /// Appends a late callbook answer ATOMICALLY behind the live-gate, keeping
    /// only the candidates whose field is still empty in the fold read on this
    /// row-locked connection, so a concurrent edit can neither be overwritten
    /// nor bumped past. `NoOp` when nothing would fill, or when the entry no
    /// longer carries `looked_up`, the callsign the answer was asked for. Server-minted:
    /// `actor_id` is `None`. The filled name and location are remembered for
    /// this net under `PreserveOnNull`, in the same transaction, exactly as an
    /// add's are.
    pub async fn enrich_check_in(
        &self,
        enrichment: CheckInEnrichment<'_>,
    ) -> Result<EnrichOutcome, sqlx::Error> {
        let CheckInEnrichment {
            session_id,
            check_in_id,
            looked_up,
            name,
            location,
            grid,
            source,
            at_millis,
        } = enrichment;
        let mut tx = self.pool.begin().await?;
        let definition_id = match guard_live_in_tx(&mut tx, session_id, at_millis).await? {
            Some(definition_id) => definition_id,
            None => {
                let exists = sqlx::query!(
                    "SELECT 1 as one FROM net_sessions WHERE id = $1",
                    session_id
                )
                .fetch_optional(&mut *tx)
                .await?
                .is_some();
                tx.rollback().await?;
                return Ok(if exists {
                    EnrichOutcome::NotLive
                } else {
                    EnrichOutcome::Missing
                });
            }
        };

        // Read on the row-locked connection, so what counts as "still empty"
        // cannot move between this fold and the append.
        let folded = replay(&events_since_in_tx(&mut tx, session_id).await?, 0);
        // A callsign corrected while the lookup ran makes the answer describe
        // another station: it must not fill this entry nor teach the corrected
        // callsign's memory.
        let Some(entry) = folded
            .roster
            .iter()
            .find(|entry| entry.check_in_id == check_in_id && entry.callsign == *looked_up)
        else {
            tx.rollback().await?;
            return Ok(EnrichOutcome::NoOp);
        };
        // Keep only what will fill, so the log says what the event did and a
        // fill-less enrichment is never written: that is what lets every
        // client, the public page included, bump in step with the server.
        let name = name.filter(|_| entry.name.is_none());
        let location = location.filter(|_| entry.location.is_none());
        let grid = grid.filter(|_| entry.grid.is_none());
        if name.is_none() && location.is_none() && grid.is_none() {
            tx.rollback().await?;
            return Ok(EnrichOutcome::NoOp);
        }
        let callsign = entry.callsign.clone();

        let event = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::CheckinEnriched {
                check_in_id,
                name: name.cloned(),
                location: location.cloned(),
                grid: grid.cloned(),
                source,
            },
            None,
            at_millis,
        )
        .await?;
        // The same policy as the add's own upsert: a fill never erases what a
        // person typed on an earlier net, and the next check-in of this
        // callsign here prefills what the callbook answered.
        upsert_roster_memory_in_tx(
            &mut tx,
            definition_id,
            callsign.as_str(),
            name.map(Name::as_str),
            location.map(Location::as_str),
            at_millis,
            MergePolicy::PreserveOnNull,
        )
        .await?;
        tx.commit().await?;
        Ok(EnrichOutcome::Enriched(event))
    }

    /// Sets or clears the net-level note ATOMICALLY behind the live-gate,
    /// mirroring [`NetSessionRepo::reorder_roster`].
    pub async fn set_net_note(
        &self,
        session_id: Uuid,
        note: Option<Note>,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<NoteOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if guard_live_in_tx(&mut tx, session_id, at_millis)
            .await?
            .is_none()
        {
            let exists = sqlx::query!(
                "SELECT 1 as one FROM net_sessions WHERE id = $1",
                session_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            tx.rollback().await?;
            return Ok(if exists {
                NoteOutcome::NotLive
            } else {
                NoteOutcome::Missing
            });
        }

        let events = events_since_in_tx(&mut tx, session_id).await?;
        let folded = replay(&events, 0);
        if folded.net_note == note {
            tx.rollback().await?;
            return Ok(NoteOutcome::NoOp);
        }

        let event = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::SessionNoteSet { note },
            actor_id,
            at_millis,
        )
        .await?;
        tx.commit().await?;
        Ok(NoteOutcome::Set(event))
    }

    /// Sets the session's standing ROSTER ORDERING MODE atomically behind the
    /// live-gate, mirroring [`NetSessionRepo::set_net_note`]. Appends only the
    /// mode event: turning worked-sink on sinks already-worked stations in the
    /// view at once, and turning it off shows the base order again.
    pub async fn set_roster_order_mode(
        &self,
        session_id: Uuid,
        mode: RosterOrderMode,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> Result<OrderModeOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if guard_live_in_tx(&mut tx, session_id, at_millis)
            .await?
            .is_none()
        {
            let exists = sqlx::query!(
                "SELECT 1 as one FROM net_sessions WHERE id = $1",
                session_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            tx.rollback().await?;
            return Ok(if exists {
                OrderModeOutcome::NotLive
            } else {
                OrderModeOutcome::Missing
            });
        }

        let events = events_since_in_tx(&mut tx, session_id).await?;
        let folded = replay(&events, 0);
        if folded.roster_order_mode == mode {
            tx.rollback().await?;
            return Ok(OrderModeOutcome::NoOp);
        }

        let mode_set = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::RosterOrderModeSet { mode },
            actor_id,
            at_millis,
        )
        .await?;
        tx.commit().await?;
        Ok(OrderModeOutcome::Set(mode_set))
    }

    /// Marks a LIVE + ACTIVE session STALLED atomically: the guarded flip and
    /// the `ncs.stalled` append commit in ONE transaction, or neither. The
    /// `AND control_state = 'active'` guard makes a second stall tick a no-op.
    /// System-originated: `actor_id = None`.
    pub async fn stall(
        &self,
        session_id: Uuid,
        at_millis: u64,
    ) -> Result<StallOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let at = utc_from_millis(at_millis);
        let flipped = sqlx::query!(
            "UPDATE net_sessions
             SET control_state = 'stalled', stalled_at_millis = $2, updated_at = $3
             WHERE id = $1 AND lifecycle = 'live' AND control_state = 'active'",
            session_id,
            at_millis as i64,
            at,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if !flipped {
            let outcome = self.classify_control_noop(&mut tx, session_id).await?;
            tx.rollback().await?;
            return Ok(match outcome {
                ControlNoop::Missing => StallOutcome::Missing,
                ControlNoop::Present => StallOutcome::NotApplicable,
            });
        }
        let event = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::NcsStalled,
            None,
            at_millis,
        )
        .await?;
        tx.commit().await?;
        Ok(StallOutcome::Stalled(event))
    }

    /// Returns a STALLED session to ACTIVE atomically when the original active
    /// NCS's heartbeat returns. The `AND control_state = 'stalled'` guard makes
    /// it idempotent, and inert once a claim already brought the net back.
    /// System-originated: `actor_id = None`.
    pub async fn resume(
        &self,
        session_id: Uuid,
        at_millis: u64,
    ) -> Result<ResumeOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let at = utc_from_millis(at_millis);
        let flipped = sqlx::query!(
            "UPDATE net_sessions
             SET control_state = 'active', stalled_at_millis = NULL, updated_at = $2
             WHERE id = $1 AND lifecycle = 'live' AND control_state = 'stalled'",
            session_id,
            at,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if !flipped {
            let outcome = self.classify_control_noop(&mut tx, session_id).await?;
            tx.rollback().await?;
            return Ok(match outcome {
                ControlNoop::Missing => ResumeOutcome::Missing,
                ControlNoop::Present => ResumeOutcome::NotApplicable,
            });
        }
        let event = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::NcsResumed,
            None,
            at_millis,
        )
        .await?;
        tx.commit().await?;
        Ok(ResumeOutcome::Resumed(event))
    }

    /// VOLUNTARY handoff on a healthy session: moves the active NCS to
    /// `new_ncs_account_id` atomically, keeping `control_state` `active`.
    /// Guarded on `control_state = 'active' AND active_ncs_account_id = caller`
    /// so only the CURRENT active NCS can hand off. Both handoff paths mint the
    /// same `control.handed-off` kind; `new_ncs_callsign` is stored on it.
    pub async fn hand_off(
        &self,
        session_id: Uuid,
        caller: Uuid,
        new_ncs_account_id: Uuid,
        new_ncs_callsign: Option<&Callsign>,
        at_millis: u64,
    ) -> Result<HandoffOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let at = utc_from_millis(at_millis);
        let flipped = sqlx::query!(
            "UPDATE net_sessions
             SET active_ncs_account_id = $2, control_state = 'active',
                 stalled_at_millis = NULL, updated_at = $3
             WHERE id = $1 AND lifecycle = 'live' AND control_state = 'active'
               AND active_ncs_account_id = $4",
            session_id,
            new_ncs_account_id,
            at,
            caller,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if !flipped {
            let outcome = self.classify_control_noop(&mut tx, session_id).await?;
            tx.rollback().await?;
            return Ok(match outcome {
                ControlNoop::Missing => HandoffOutcome::Missing,
                ControlNoop::Present => HandoffOutcome::NotApplicable,
            });
        }
        let event = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::ControlHandedOff {
                new_ncs_account_id,
                new_ncs_callsign: new_ncs_callsign.cloned(),
            },
            Some(caller),
            at_millis,
        )
        .await?;
        tx.commit().await?;
        Ok(HandoffOutcome::HandedOff(event))
    }

    /// INVOLUNTARY claim of a STALLED session: the claimer becomes the active
    /// NCS and the net returns to `active` under them. Guarded on
    /// `control_state = 'stalled'` so a claim on a non-stalled session appends
    /// nothing. Same `control.handed-off` kind as the voluntary path, storing
    /// `claimer_callsign`.
    pub async fn claim_control(
        &self,
        session_id: Uuid,
        claimer: Uuid,
        claimer_callsign: Option<&Callsign>,
        at_millis: u64,
    ) -> Result<ClaimControlOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let at = utc_from_millis(at_millis);
        let flipped = sqlx::query!(
            "UPDATE net_sessions
             SET active_ncs_account_id = $2, control_state = 'active',
                 stalled_at_millis = NULL, updated_at = $3
             WHERE id = $1 AND lifecycle = 'live' AND control_state = 'stalled'",
            session_id,
            claimer,
            at,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if !flipped {
            let outcome = self.classify_control_noop(&mut tx, session_id).await?;
            tx.rollback().await?;
            return Ok(match outcome {
                ControlNoop::Missing => ClaimControlOutcome::Missing,
                ControlNoop::Present => ClaimControlOutcome::NotStalled,
            });
        }
        let event = append_in_tx(
            &mut tx,
            session_id,
            &SessionEventBody::ControlHandedOff {
                new_ncs_account_id: claimer,
                new_ncs_callsign: claimer_callsign.cloned(),
            },
            Some(claimer),
            at_millis,
        )
        .await?;
        tx.commit().await?;
        Ok(ClaimControlOutcome::Claimed(event))
    }

    async fn classify_control_noop(
        &self,
        tx: &mut sqlx::PgConnection,
        session_id: Uuid,
    ) -> Result<ControlNoop, sqlx::Error> {
        let exists = sqlx::query!(
            "SELECT 1 as one FROM net_sessions WHERE id = $1",
            session_id
        )
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
        Ok(if exists {
            ControlNoop::Present
        } else {
            ControlNoop::Missing
        })
    }

    /// Lists every LIVE session's denormalized control snapshot for the presence
    /// sweep: one indexed scan over the live set, never folding an event log.
    pub async fn list_live_control_states(&self) -> Result<Vec<LiveSessionControl>, sqlx::Error> {
        let rows = sqlx::query!(
            "SELECT id, control_state, active_ncs_account_id, stalled_at_millis
             FROM net_sessions
             WHERE lifecycle = 'live'"
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok(LiveSessionControl {
                    session_id: r.id,
                    control_state: control_state_from(&r.control_state)?,
                    active_ncs_account_id: r.active_ncs_account_id,
                    stalled_at_millis: r.stalled_at_millis.map(|m| m as u64),
                })
            })
            .collect()
    }

    /// The definition's current live session id, or `None`. At most one row can
    /// ever match: the `net_sessions_one_live_per_definition` partial unique
    /// index is the authority.
    pub async fn find_live_session_id_by_definition(
        &self,
        definition_id: Uuid,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT id FROM net_sessions WHERE definition_id = $1 AND lifecycle = 'live'",
            definition_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.id))
    }

    /// Looks up a session by id. A missing id → `None`.
    pub async fn find(&self, id: Uuid) -> Result<Option<NetSessionRow>, sqlx::Error> {
        let row = sqlx::query_as!(
            SessionRowRaw,
            "SELECT id, definition_id, definition_version, definition_snapshot,
                    lifecycle, started_at, closed_at,
                    control_state, active_ncs_account_id, stalled_at_millis, last_seq,
                    created_at, updated_at
             FROM net_sessions WHERE id = $1",
            id,
        )
        .fetch_optional(&self.pool)
        .await?;

        match row {
            None => Ok(None),
            Some(row) => Ok(Some(row.into_row()?)),
        }
    }
}

impl NetSessionStore for NetSessionRepo {
    fn start_audited<'a>(
        &'a self,
        definition: &'a NetDefinition,
        actor: Uuid,
        ncs_callsign: Option<&'a Callsign>,
        started_at_millis: u64,
    ) -> StorageFuture<'a, StartOutcome> {
        Box::pin(async move {
            self.start_audited(
                definition,
                Some(actor),
                ncs_callsign,
                started_at_millis,
                |session_id| Some(session_started(actor, session_id, definition.id)),
            )
            .await
            .map_err(storage_error)
        })
    }

    fn close(
        &self,
        session_id: Uuid,
        closed_at_millis: u64,
        actor_id: Option<Uuid>,
    ) -> StorageFuture<'_, CloseOutcome> {
        Box::pin(async move {
            self.close(session_id, closed_at_millis, actor_id)
                .await
                .map_err(storage_error)
        })
    }

    fn close_audited(
        &self,
        session_id: Uuid,
        closed_at_millis: u64,
        actor_id: Option<Uuid>,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, CloseOutcome> {
        Box::pin(async move {
            self.close_audited(session_id, closed_at_millis, actor_id, audit)
                .await
                .map_err(storage_error)
        })
    }

    fn stall(&self, session_id: Uuid, at_millis: u64) -> StorageFuture<'_, StallOutcome> {
        Box::pin(async move {
            self.stall(session_id, at_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn resume(&self, session_id: Uuid, at_millis: u64) -> StorageFuture<'_, ResumeOutcome> {
        Box::pin(async move {
            self.resume(session_id, at_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn hand_off<'a>(
        &'a self,
        session_id: Uuid,
        caller: Uuid,
        new_ncs_account_id: Uuid,
        new_ncs_callsign: Option<&'a Callsign>,
        at_millis: u64,
    ) -> StorageFuture<'a, HandoffOutcome> {
        Box::pin(async move {
            self.hand_off(
                session_id,
                caller,
                new_ncs_account_id,
                new_ncs_callsign,
                at_millis,
            )
            .await
            .map_err(storage_error)
        })
    }

    fn claim_control<'a>(
        &'a self,
        session_id: Uuid,
        claimer: Uuid,
        claimer_callsign: Option<&'a Callsign>,
        at_millis: u64,
    ) -> StorageFuture<'a, ClaimControlOutcome> {
        Box::pin(async move {
            self.claim_control(session_id, claimer, claimer_callsign, at_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn list_live_control_states(&self) -> StorageFuture<'_, Vec<LiveSessionControl>> {
        Box::pin(async move { self.list_live_control_states().await.map_err(storage_error) })
    }

    fn find_live_session_id_by_definition(
        &self,
        definition_id: Uuid,
    ) -> StorageFuture<'_, Option<Uuid>> {
        Box::pin(async move {
            self.find_live_session_id_by_definition(definition_id)
                .await
                .map_err(storage_error)
        })
    }

    fn find(&self, id: Uuid) -> StorageFuture<'_, Option<NetSessionRow>> {
        Box::pin(async move { self.find(id).await.map_err(storage_error) })
    }
}

impl SessionWriteStore for NetSessionRepo {
    fn add_check_in<'a>(
        &'a self,
        check_in: NewCheckIn<'a>,
    ) -> StorageFuture<'a, AddCheckInOutcome> {
        Box::pin(async move { self.add_check_in(check_in).await.map_err(storage_error) })
    }

    fn edit_check_in<'a>(&'a self, edit: CheckInEdit<'a>) -> StorageFuture<'a, EditCheckInOutcome> {
        Box::pin(async move { self.edit_check_in(edit).await.map_err(storage_error) })
    }

    fn remove_check_in(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        expected_version: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, EditCheckInOutcome> {
        Box::pin(async move {
            self.remove_check_in(
                session_id,
                check_in_id,
                expected_version,
                actor_id,
                at_millis,
            )
            .await
            .map_err(storage_error)
        })
    }

    fn moderate_check_in(
        &self,
        session_id: Uuid,
        check_in_id: Uuid,
        block: bool,
        expected_version: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, ModerateOutcome> {
        Box::pin(async move {
            self.moderate_check_in(
                session_id,
                check_in_id,
                block,
                expected_version,
                actor_id,
                at_millis,
            )
            .await
            .map_err(storage_error)
        })
    }

    fn enrich_check_in<'a>(
        &'a self,
        enrichment: CheckInEnrichment<'a>,
    ) -> StorageFuture<'a, EnrichOutcome> {
        Box::pin(async move {
            self.enrich_check_in(enrichment)
                .await
                .map_err(storage_error)
        })
    }

    fn reorder_roster(
        &self,
        session_id: Uuid,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, ReorderOutcome> {
        Box::pin(async move {
            self.reorder_roster(session_id, actor_id, at_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn arrange_roster<'a>(
        &'a self,
        session_id: Uuid,
        order: &'a [Uuid],
        expected_order_seq: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'a, ArrangeOutcome> {
        Box::pin(async move {
            self.arrange_roster(session_id, order, expected_order_seq, actor_id, at_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn set_roster_order_mode(
        &self,
        session_id: Uuid,
        mode: RosterOrderMode,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, OrderModeOutcome> {
        Box::pin(async move {
            self.set_roster_order_mode(session_id, mode, actor_id, at_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn set_worked_station(
        &self,
        session_id: Uuid,
        check_in_id: Option<Uuid>,
        expected_roll_seq: Option<u64>,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, WorkedStationOutcome> {
        Box::pin(async move {
            self.set_worked_station(
                session_id,
                check_in_id,
                expected_roll_seq,
                actor_id,
                at_millis,
            )
            .await
            .map_err(storage_error)
        })
    }

    fn roll_call<'a>(
        &'a self,
        session_id: Uuid,
        command: &'a RollCallCommand,
        expected_roll_seq: u64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'a, RollCallOutcome> {
        Box::pin(async move {
            self.roll_call(session_id, command, expected_roll_seq, actor_id, at_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn set_net_note(
        &self,
        session_id: Uuid,
        note: Option<Note>,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, NoteOutcome> {
        Box::pin(async move {
            self.set_net_note(session_id, note, actor_id, at_millis)
                .await
                .map_err(storage_error)
        })
    }

    fn change_frequency(
        &self,
        session_id: Uuid,
        connection_id: Uuid,
        operating_frequency_hz: i64,
        actor_id: Option<Uuid>,
        at_millis: u64,
    ) -> StorageFuture<'_, ChangeFrequencyOutcome> {
        Box::pin(async move {
            self.change_frequency(
                session_id,
                connection_id,
                operating_frequency_hz,
                actor_id,
                at_millis,
            )
            .await
            .map_err(storage_error)
        })
    }
}
