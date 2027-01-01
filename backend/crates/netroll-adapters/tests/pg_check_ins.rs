// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Check-ins: adding, editing, enriching, moderating and removing them.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::net_sessions::NetSessionRepo;
use netroll_adapters::pg::roster_memory::RosterMemoryRepo;
use netroll_adapters::pg::session_events::SessionEventLog;
use netroll_domain::callsign::parse_callsign;
use netroll_domain::check_in::{
    CheckInSource, EnrichmentSource, Precedence, StayingStatus, parse_location, parse_name,
    parse_signal_report, parse_traffic_count,
};
use netroll_domain::event::{SessionEvent, SessionEventBody};
use netroll_domain::fold::SessionLifecycle;
use netroll_domain::ports::live::{
    AddCheckInOutcome, CheckInEdit, CheckInEnrichment, CloseOutcome, EditCheckInOutcome,
    EnrichOutcome, ModerateOutcome, NewCheckIn, StartOutcome,
};
use pg_fixtures::{
    check_out_at, event_kinds, migrated_pool, now_millis, seed_account, seed_definition,
    seed_live_session,
};
use sqlx::PgPool;

#[tokio::test]
async fn add_check_in_appends_checkin_added_and_folds_a_one_row_roster() {
    // The guarded live-gate write and the checkin.added
    // append commit in ONE transaction; the folded log carries the new roster
    // row and last_seq advances — the atomic add mirrors change_frequency.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "checkin-owner@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let check_in_id = uuid::Uuid::now_v7();
    let callsign = parse_callsign("W1AW").expect("valid callsign");
    let outcome = sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add check-in");
    let event = match outcome {
        AddCheckInOutcome::Added(event) => event,
        other => panic!("expected Added, got {other:?}"),
    };
    // The returned event is the exact appended checkin.added at seq 2.
    assert_eq!(event.seq, 2);
    assert_eq!(event.actor_id, Some(actor));
    assert!(matches!(
        &event.body,
        SessionEventBody::CheckinAdded { check_in_id: id, callsign: c, client_event_id: None, .. }
            if *id == check_in_id && c.as_str() == "W1AW"
    ));

    // Exactly one checkin.added appended at seq 2, folding to a one-row roster.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 2);
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.roster.len(), 1);
    assert_eq!(state.roster[0].callsign.as_str(), "W1AW");
    assert_eq!(state.roster[0].check_in_id, check_in_id);

    // The session stays live (a check-in is not a lifecycle transition).
    let found = sessions
        .find(row.id)
        .await
        .expect("find")
        .expect("session exists");
    assert_eq!(found.lifecycle, SessionLifecycle::Live);
    assert_eq!(found.last_seq, 2);
}

#[tokio::test]
async fn edit_check_in_appends_checkin_updated_behind_the_version_cas() {
    // An edit with the CORRECT expectedVersion appends
    // checkin.updated and bumps the folded version; a stale expectedVersion is
    // refused (StaleVersion) with no phantom event.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "edit-owner@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    let callsign = parse_callsign("W1AW").expect("valid callsign");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add");

    // A stale version (0) is refused before any append.
    let stale = sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 0,
            callsign: &parse_callsign("W1AX").expect("valid"),
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 2_000,
        })
        .await
        .expect("edit call");
    assert!(matches!(stale, EditCheckInOutcome::StaleVersion));

    // The correct version (1) succeeds and appends checkin.updated at seq 3.
    let name = parse_name("Maria").expect("valid").expect("some");
    let location = parse_location("Hartford, CT")
        .expect("valid")
        .expect("some");
    let outcome = sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 1,
            callsign: &parse_callsign("W1AX").expect("valid"),
            name: Some(&name),
            location: Some(&location),
            grid: None,
            signal_report: None,
            staying: StayingStatus::StayingForComments,
            precedence: Precedence::Routine,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 3_000,
        })
        .await
        .expect("edit call");
    let event = match outcome {
        EditCheckInOutcome::Applied(event) => event,
        other => panic!("expected Applied, got {other:?}"),
    };
    assert_eq!(event.seq, 3);
    assert_eq!(event.body.kind(), "checkin.updated");

    // The log folds to a version-2 entry with the replaced fields.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.roster.len(), 1);
    assert_eq!(state.roster[0].callsign.as_str(), "W1AX");
    assert_eq!(state.roster[0].version, 2);
    assert_eq!(
        state.roster[0].name.as_ref().map(|n| n.as_str()),
        Some("Maria")
    );

    // A second edit at the STALE version 1 is now refused (the CAS moved to 2).
    let refused = sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 1,
            callsign: &parse_callsign("W1AW").expect("valid"),
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 4_000,
        })
        .await
        .expect("edit call");
    assert!(matches!(refused, EditCheckInOutcome::StaleVersion));
    // No phantom append — still exactly 3 events.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 3);
}

#[tokio::test]
async fn editing_round_trips_both_notes_through_the_log_independently() {
    // The two per-station notes persist and reload
    // as SEPARATE fields through the same append-only log — setting one never
    // moves the other, and neither needs a column, a migration or a backfill.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "notes-owner@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    let callsign = parse_callsign("W1AW").expect("valid callsign");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add");

    let staff = netroll_domain::check_in::parse_note("STAFF: sounded rough")
        .expect("valid")
        .expect("some");
    let public = netroll_domain::check_in::parse_note("PUBLIC: relaying for W1BBB")
        .expect("valid")
        .expect("some");
    sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 1,
            callsign: &callsign,
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: Some(&staff),
            public_note: Some(&public),
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 2_000,
        })
        .await
        .expect("edit call");

    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(
        state.roster[0].notes.as_ref().map(|n| n.as_str()),
        Some("STAFF: sounded rough")
    );
    assert_eq!(
        state.roster[0].public_note.as_ref().map(|n| n.as_str()),
        Some("PUBLIC: relaying for W1BBB")
    );

    // Clearing ONLY the public note leaves the staff note where it was.
    sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 2,
            callsign: &callsign,
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: Some(&staff),
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 3_000,
        })
        .await
        .expect("edit call");
    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(
        state.roster[0].notes.as_ref().map(|n| n.as_str()),
        Some("STAFF: sounded rough")
    );
    assert!(state.roster[0].public_note.is_none());
}

#[tokio::test]
async fn editing_round_trips_precedence_and_traffic_through_the_fold() {
    // An edit setting precedence=emergency + traffic=3 folds
    // onto the roster and derives the precedence/traffic corrections.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "prec-owner@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add");

    let traffic = parse_traffic_count(Some(3)).expect("valid");
    let outcome = sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 1,
            callsign: &parse_callsign("W1AW").expect("valid"),
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Emergency,
            traffic,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 2_000,
        })
        .await
        .expect("edit call");
    assert!(matches!(outcome, EditCheckInOutcome::Applied(_)));

    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.roster[0].precedence, Precedence::Emergency);
    assert_eq!(state.roster[0].traffic.map(|t| t.get()), Some(3));
    assert!(
        state.roster[0]
            .corrections
            .iter()
            .any(|c| c.field == netroll_domain::fold::CorrectionField::Precedence)
    );
}

/// A live session with one bare check-in (seq 2) for the enrichment tests;
/// returns the repos, the log, the definition, the row and the check-in id.
async fn session_with_a_bare_check_in(
    pool: &PgPool,
    email: &str,
) -> (
    NetSessionRepo,
    SessionEventLog,
    netroll_domain::net::NetDefinition,
    netroll_domain::ports::live::NetSessionRow,
    uuid::Uuid,
    u64,
) {
    let (sessions, log, definition) = seed_definition(pool, email).await;
    let started_at = now_millis();
    let actor = seed_account(pool, &format!("actor-{email}")).await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    let callsign = parse_callsign("AA7BQ").expect("valid callsign");
    match sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add check-in")
    {
        AddCheckInOutcome::Added(_) => {}
        other => panic!("expected Added, got {other:?}"),
    }
    (sessions, log, definition, *row, check_in_id, started_at)
}

fn name_of(text: &str) -> netroll_domain::check_in::Name {
    parse_name(text).expect("valid").expect("non-blank")
}

fn location_of(text: &str) -> netroll_domain::check_in::Location {
    parse_location(text).expect("valid").expect("non-blank")
}

fn grid_of(text: &str) -> netroll_domain::profile::Grid {
    netroll_domain::profile::parse_grid(text).expect("valid grid")
}

async fn folded_entry(
    log: &SessionEventLog,
    session_id: uuid::Uuid,
    check_in_id: uuid::Uuid,
) -> Option<netroll_domain::fold::RosterEntry> {
    let events = log.events_since(session_id, 0).await.expect("read the log");
    netroll_domain::fold::replay(&events, 0)
        .roster
        .into_iter()
        .find(|e| e.check_in_id == check_in_id)
}

#[tokio::test]
async fn enrich_check_in_fills_only_the_still_empty_fields_and_bumps_the_version() {
    // The entry already holds a name (an edit landed while the lookup ran);
    // the enrichment offers all three; only location and grid land, the
    // payload carries only those two, the version bumps once, no actor.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, _definition, row, check_in_id, at) =
        session_with_a_bare_check_in(&pool, "enrich-fill@example.com").await;
    let callsign = parse_callsign("AA7BQ").expect("valid");
    match sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 1,
            callsign: &callsign,
            name: Some(&name_of("Typed Name")),
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: None,
            at_millis: at + 2_000,
        })
        .await
        .expect("edit")
    {
        EditCheckInOutcome::Applied(_) => {}
        other => panic!("expected Applied, got {other:?}"),
    }

    let outcome = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: row.id,
            check_in_id,
            looked_up: &parse_callsign("AA7BQ").expect("valid callsign"),
            name: Some(&name_of("Callbook Name")),
            location: Some(&location_of("Scottsdale, AZ")),
            grid: Some(&grid_of("DM32af")),
            source: EnrichmentSource::Qrz,
            at_millis: at + 3_000,
        })
        .await
        .expect("enrich call");
    let event = match outcome {
        EnrichOutcome::Enriched(event) => event,
        other => panic!("expected Enriched, got {other:?}"),
    };
    assert_eq!(event.actor_id, None, "server-minted");
    match &event.body {
        SessionEventBody::CheckinEnriched {
            name,
            location,
            grid,
            source,
            ..
        } => {
            assert_eq!(name, &None, "the held name is not carried");
            assert_eq!(
                location.as_ref().map(|l| l.as_str()),
                Some("Scottsdale, AZ")
            );
            assert_eq!(grid.as_ref().map(|g| g.as_str()), Some("DM32af"));
            assert_eq!(*source, EnrichmentSource::Qrz);
        }
        other => panic!("expected CheckinEnriched, got {other:?}"),
    }
    let entry = folded_entry(&log, row.id, check_in_id)
        .await
        .expect("on the roster");
    assert_eq!(entry.name.as_ref().map(|n| n.as_str()), Some("Typed Name"));
    assert_eq!(
        entry.location.as_ref().map(|l| l.as_str()),
        Some("Scottsdale, AZ")
    );
    assert_eq!(entry.grid.as_ref().map(|g| g.as_str()), Some("DM32af"));
    assert_eq!(entry.version, 3, "add 1, edit 2, enrichment 3");
    assert_eq!(
        event_kinds(&log, row.id).await,
        vec![
            "session.started",
            "checkin.added",
            "checkin.updated",
            "checkin.enriched"
        ]
    );
}

#[tokio::test]
async fn enrich_check_in_is_a_noop_when_every_offered_field_is_already_filled() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, _definition, row, check_in_id, at) =
        session_with_a_bare_check_in(&pool, "enrich-full@example.com").await;
    // Control: the same call on the bare entry appends.
    let first = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: row.id,
            check_in_id,
            looked_up: &parse_callsign("AA7BQ").expect("valid callsign"),
            name: Some(&name_of("Fred")),
            location: None,
            grid: None,
            source: EnrichmentSource::Hamcall,
            at_millis: at + 2_000,
        })
        .await
        .expect("enrich call");
    assert!(matches!(first, EnrichOutcome::Enriched(_)), "{first:?}");
    let before = event_kinds(&log, row.id).await.len();

    let again = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: row.id,
            check_in_id,
            looked_up: &parse_callsign("AA7BQ").expect("valid callsign"),
            name: Some(&name_of("Another Fred")),
            location: None,
            grid: None,
            source: EnrichmentSource::Qrz,
            at_millis: at + 3_000,
        })
        .await
        .expect("enrich call");
    assert!(matches!(again, EnrichOutcome::NoOp), "{again:?}");
    assert_eq!(
        event_kinds(&log, row.id).await.len(),
        before,
        "nothing appended"
    );
    let entry = folded_entry(&log, row.id, check_in_id)
        .await
        .expect("on the roster");
    assert_eq!(entry.version, 2, "no second bump");
    assert_eq!(entry.name.as_ref().map(|n| n.as_str()), Some("Fred"));
}

#[tokio::test]
async fn enrich_check_in_is_a_noop_for_a_removed_entry() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, _definition, row, check_in_id, at) =
        session_with_a_bare_check_in(&pool, "enrich-removed@example.com").await;
    match sessions
        .remove_check_in(row.id, check_in_id, 1, None, at + 2_000)
        .await
        .expect("remove")
    {
        EditCheckInOutcome::Applied(_) => {}
        other => panic!("expected Applied, got {other:?}"),
    }
    let before = event_kinds(&log, row.id).await.len();
    let outcome = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: row.id,
            check_in_id,
            looked_up: &parse_callsign("AA7BQ").expect("valid callsign"),
            name: Some(&name_of("Fred")),
            location: Some(&location_of("Scottsdale, AZ")),
            grid: None,
            source: EnrichmentSource::Qrz,
            at_millis: at + 3_000,
        })
        .await
        .expect("enrich call");
    assert!(matches!(outcome, EnrichOutcome::NoOp), "{outcome:?}");
    assert_eq!(
        event_kinds(&log, row.id).await.len(),
        before,
        "nothing appended"
    );
}

#[tokio::test]
async fn enrich_check_in_is_not_live_after_close_and_missing_for_an_unknown_session() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, _definition, row, check_in_id, at) =
        session_with_a_bare_check_in(&pool, "enrich-closed@example.com").await;
    sessions
        .close(row.id, at + 2_000, None)
        .await
        .expect("close");
    let before = event_kinds(&log, row.id).await.len();
    let outcome = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: row.id,
            check_in_id,
            looked_up: &parse_callsign("AA7BQ").expect("valid callsign"),
            name: Some(&name_of("Fred")),
            location: None,
            grid: None,
            source: EnrichmentSource::Qrz,
            at_millis: at + 3_000,
        })
        .await
        .expect("enrich call");
    assert!(matches!(outcome, EnrichOutcome::NotLive), "{outcome:?}");
    assert_eq!(
        event_kinds(&log, row.id).await.len(),
        before,
        "nothing appended"
    );

    let missing = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: uuid::Uuid::now_v7(),
            check_in_id,
            looked_up: &parse_callsign("AA7BQ").expect("valid callsign"),
            name: Some(&name_of("Fred")),
            location: None,
            grid: None,
            source: EnrichmentSource::Qrz,
            at_millis: at + 4_000,
        })
        .await
        .expect("enrich call");
    assert!(matches!(missing, EnrichOutcome::Missing), "{missing:?}");
}

#[tokio::test]
async fn enrich_check_in_remembers_the_filled_name_and_location_for_this_net() {
    // The next check-in of the callsign on this net prefills what the callbook
    // filled, under PreserveOnNull: a later enrichment of the location alone
    // keeps the remembered name.
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition, row, check_in_id, at) =
        session_with_a_bare_check_in(&pool, "enrich-memory@example.com").await;
    let memory = RosterMemoryRepo::new(pool.clone());
    assert_eq!(
        memory
            .lookup(definition.id, "AA7BQ")
            .await
            .expect("lookup")
            .and_then(|r| r.name),
        None,
        "the bare add remembered no name"
    );
    let outcome = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: row.id,
            check_in_id,
            looked_up: &parse_callsign("AA7BQ").expect("valid callsign"),
            name: Some(&name_of("Fred Lloyd")),
            location: Some(&location_of("Scottsdale, AZ")),
            grid: Some(&grid_of("DM32af")),
            source: EnrichmentSource::Qrz,
            at_millis: at + 2_000,
        })
        .await
        .expect("enrich call");
    assert!(matches!(outcome, EnrichOutcome::Enriched(_)), "{outcome:?}");
    let remembered = memory
        .lookup(definition.id, "AA7BQ")
        .await
        .expect("lookup")
        .expect("remembered");
    assert_eq!(remembered.name.as_deref(), Some("Fred Lloyd"));
    assert_eq!(remembered.location.as_deref(), Some("Scottsdale, AZ"));
}

#[tokio::test]
async fn enrich_check_in_writes_no_memory_on_a_noop() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition, row, check_in_id, at) =
        session_with_a_bare_check_in(&pool, "enrich-memory-noop@example.com").await;
    match sessions
        .remove_check_in(row.id, check_in_id, 1, None, at + 2_000)
        .await
        .expect("remove")
    {
        EditCheckInOutcome::Applied(_) => {}
        other => panic!("expected Applied, got {other:?}"),
    }
    let outcome = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: row.id,
            check_in_id,
            looked_up: &parse_callsign("AA7BQ").expect("valid callsign"),
            name: Some(&name_of("Fred Lloyd")),
            location: None,
            grid: None,
            source: EnrichmentSource::Qrz,
            at_millis: at + 3_000,
        })
        .await
        .expect("enrich call");
    assert!(matches!(outcome, EnrichOutcome::NoOp), "{outcome:?}");
    assert_eq!(
        RosterMemoryRepo::new(pool.clone())
            .lookup(definition.id, "AA7BQ")
            .await
            .expect("lookup")
            .and_then(|r| r.name),
        None,
        "a no-op writes nothing"
    );
}

#[tokio::test]
async fn enrich_check_in_is_a_noop_when_the_callsign_was_corrected_meanwhile() {
    // The lookup ran for the callsign as added; an operator corrected it before
    // the answer came back. The answer describes another station, so it must
    // neither fill the corrected entry nor teach the corrected callsign's memory.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition, row, check_in_id, at) =
        session_with_a_bare_check_in(&pool, "enrich-recalled@example.com").await;
    let corrected = parse_callsign("W1AW").expect("valid callsign");
    match sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 1,
            callsign: &corrected,
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: None,
            at_millis: at + 2_000,
        })
        .await
        .expect("edit")
    {
        EditCheckInOutcome::Applied(_) => {}
        other => panic!("expected Applied, got {other:?}"),
    }
    let before = event_kinds(&log, row.id).await.len();

    let stale = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: row.id,
            check_in_id,
            looked_up: &parse_callsign("AA7BQ").expect("valid callsign"),
            name: Some(&name_of("Fred Lloyd")),
            location: Some(&location_of("Scottsdale, AZ")),
            grid: Some(&grid_of("DM32af")),
            source: EnrichmentSource::Qrz,
            at_millis: at + 3_000,
        })
        .await
        .expect("enrich call");
    assert!(matches!(stale, EnrichOutcome::NoOp), "{stale:?}");
    assert_eq!(
        event_kinds(&log, row.id).await.len(),
        before,
        "nothing appended"
    );
    let memory = RosterMemoryRepo::new(pool.clone());
    assert_eq!(
        memory
            .lookup(definition.id, "W1AW")
            .await
            .expect("lookup")
            .and_then(|r| r.name),
        None,
        "the corrected callsign learned nothing"
    );

    // Control: an answer for the callsign the entry now holds still fills.
    let current = sessions
        .enrich_check_in(CheckInEnrichment {
            session_id: row.id,
            check_in_id,
            looked_up: &corrected,
            name: Some(&name_of("Hiram Maxim")),
            location: None,
            grid: None,
            source: EnrichmentSource::Qrz,
            at_millis: at + 4_000,
        })
        .await
        .expect("enrich call");
    assert!(matches!(current, EnrichOutcome::Enriched(_)), "{current:?}");
}

#[tokio::test]
async fn remove_check_in_appends_a_tombstone_and_drops_the_row() {
    // Checkin.removed drops the projected row while the log
    // retains the full history (the append-only tombstone).
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "remove-owner@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add");

    let outcome = sessions
        .remove_check_in(row.id, check_in_id, 1, Some(actor), started_at + 2_000)
        .await
        .expect("remove call");
    let event = match outcome {
        EditCheckInOutcome::Applied(event) => event,
        other => panic!("expected Applied, got {other:?}"),
    };
    assert_eq!(event.body.kind(), "checkin.removed");

    // The projected roster is empty, but BOTH events remain in the durable log.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 3); // started + added + removed
    let state = netroll_domain::fold::replay(&events, 0);
    assert!(state.roster.is_empty());
}

#[tokio::test]
async fn moderate_block_on_a_self_entry_removes_the_row_and_blocks_the_account() {
    // Moderating a self-checked-in account with block=true
    // appends BOTH checkin.removed AND station.blocked in one transaction; the
    // row drops out of the roster and the account joins the fold-derived blocklist.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "mod-block-owner@example.com").await;
    let started_at = now_millis();
    let ncs = seed_account(&pool, "mod-ncs@example.com").await;
    let participant = seed_account(&pool, "mod-participant@example.com").await;
    let row = match sessions
        .start(&definition, Some(ncs), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    // A SELF check-in: source SelfService, actor is the participant's own account.
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::SelfService,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(participant),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("self add");

    let outcome = sessions
        .moderate_check_in(row.id, check_in_id, true, 1, Some(ncs), started_at + 2_000)
        .await
        .expect("moderate call");
    let (removed, blocked) = match outcome {
        ModerateOutcome::Applied(applied) => (applied.removed, applied.blocked),
        other => panic!("expected Applied, got {other:?}"),
    };
    assert_eq!(removed.body.kind(), "checkin.removed");
    let blocked = blocked.expect("a self entry carries an account to block");
    assert_eq!(blocked.body.kind(), "station.blocked");

    // Both events landed in the durable log; the fold drops the row AND records
    // the block against the participant's account.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 4); // started + added + removed + blocked
    let state = netroll_domain::fold::replay(&events, 0);
    assert!(state.roster.is_empty());
    assert_eq!(state.blocked_account_ids, vec![participant]);
}

#[tokio::test]
async fn moderate_block_on_an_account_less_entry_appends_neither_and_refuses() {
    // A block explicitly requested against an account-less
    // staff-logged entry is refused (NothingToBlock) and the removal is NOT
    // performed — all-or-nothing.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "mod-noacct-owner@example.com").await;
    let started_at = now_millis();
    let ncs = seed_account(&pool, "mod-noacct-ncs@example.com").await;
    let row = match sessions
        .start(&definition, Some(ncs), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    // A STAFF-logged, account-less entry: source Staff, no participant account.
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: None,
            at_millis: started_at + 1_000,
        })
        .await
        .expect("staff add");

    let outcome = sessions
        .moderate_check_in(row.id, check_in_id, true, 1, Some(ncs), started_at + 2_000)
        .await
        .expect("moderate call");
    assert!(matches!(outcome, ModerateOutcome::NothingToBlock));

    // Neither event was appended: the log holds only started + added, and the
    // row is STILL on the roster (the removal did not partially succeed).
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 2); // started + added only
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.roster.len(), 1);
    assert!(state.blocked_account_ids.is_empty());
}

#[tokio::test]
async fn moderate_remove_only_appends_only_checkin_removed() {
    // A remove-only moderation (block=false) drops the row via a
    // single checkin.removed and records no block.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) =
        seed_definition(&pool, "mod-removeonly-owner@example.com").await;
    let started_at = now_millis();
    let ncs = seed_account(&pool, "mod-removeonly-ncs@example.com").await;
    let participant = seed_account(&pool, "mod-removeonly-part@example.com").await;
    let row = match sessions
        .start(&definition, Some(ncs), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::SelfService,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(participant),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("self add");

    let outcome = sessions
        .moderate_check_in(row.id, check_in_id, false, 1, Some(ncs), started_at + 2_000)
        .await
        .expect("moderate call");
    let (removed, blocked) = match outcome {
        ModerateOutcome::Applied(applied) => (applied.removed, applied.blocked),
        other => panic!("expected Applied, got {other:?}"),
    };
    assert_eq!(removed.body.kind(), "checkin.removed");
    assert!(blocked.is_none(), "block was not requested");

    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 3); // started + added + removed
    let state = netroll_domain::fold::replay(&events, 0);
    assert!(state.roster.is_empty());
    assert!(state.blocked_account_ids.is_empty());
}

#[tokio::test]
async fn moderate_with_a_stale_version_refuses_and_appends_nothing() {
    // A version-CAS miss refuses without appending either event.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "mod-stale-owner@example.com").await;
    let started_at = now_millis();
    let ncs = seed_account(&pool, "mod-stale-ncs@example.com").await;
    let participant = seed_account(&pool, "mod-stale-part@example.com").await;
    let row = match sessions
        .start(&definition, Some(ncs), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::SelfService,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(participant),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("self add");

    // Expected version 2, but the entry is at version 1 — a stale CAS.
    let outcome = sessions
        .moderate_check_in(row.id, check_in_id, true, 2, Some(ncs), started_at + 2_000)
        .await
        .expect("moderate call");
    assert!(matches!(outcome, ModerateOutcome::StaleVersion));
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 2); // started + added only — nothing appended
}

#[tokio::test]
async fn moderating_a_closed_session_returns_not_live() {
    // `moderate_check_in` shares the same
    // `guard_live_in_tx` gate as every other guarded write — a session no
    // longer `live` at write time refuses with `NotLive` and appends nothing,
    // mirroring the precedent `editing_a_check_in_on_a_closed_session_is_refused_not_live`
    // sets for the sibling edit path (previously untested for moderation).
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "mod-closed-owner@example.com").await;
    let started_at = now_millis();
    let ncs = seed_account(&pool, "mod-closed-ncs@example.com").await;
    let row = match sessions
        .start(&definition, Some(ncs), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: None,
            at_millis: started_at + 1_000,
        })
        .await
        .expect("staff add");
    sessions
        .close(row.id, started_at + 2_000, Some(ncs))
        .await
        .expect("close call");

    let outcome = sessions
        .moderate_check_in(row.id, check_in_id, false, 1, Some(ncs), started_at + 3_000)
        .await
        .expect("moderate call");
    assert!(matches!(outcome, ModerateOutcome::NotLive));

    // Nothing appended beyond started + added + closed.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 3);
}

#[tokio::test]
async fn add_check_in_for_a_blocked_account_is_refused_inside_the_add_check_in_transaction() {
    // Closing a TOCTOU window: the HTTP handler's own
    // blocklist pre-check reads an OUT-OF-transaction fold, which is not atomic
    // with the later `add_check_in` write — a block that commits in the gap
    // between the two could otherwise slip a check-in through. This test calls
    // the ADAPTER directly, bypassing the HTTP handler's pre-check entirely, to
    // prove the guard is real INSIDE `add_check_in`'s own guarded transaction —
    // not merely enforced one layer up.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "mod-race-owner@example.com").await;
    let started_at = now_millis();
    let ncs = seed_account(&pool, "mod-race-ncs@example.com").await;
    let participant = seed_account(&pool, "mod-race-part@example.com").await;
    let row = match sessions
        .start(&definition, Some(ncs), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::SelfService,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(participant),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("self add");

    // The NCS blocks the account (also removes the current row).
    let outcome = sessions
        .moderate_check_in(row.id, check_in_id, true, 1, Some(ncs), started_at + 2_000)
        .await
        .expect("moderate call");
    assert!(matches!(outcome, ModerateOutcome::Applied(_)));

    // The SAME account re-attempts a self check-in DIRECTLY via the adapter —
    // no HTTP handler in the loop, so any handler-level pre-check is
    // completely bypassed. The transaction's own re-fold must still catch it.
    let new_check_in_id = uuid::Uuid::now_v7();
    let outcome = sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id: new_check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::SelfService,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(participant),
            at_millis: started_at + 3_000,
        })
        .await
        .expect("add call");
    assert!(matches!(outcome, AddCheckInOutcome::AccountBlocked));

    // No new event was appended for the refused attempt.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 4); // started + added + removed + blocked, nothing more
}

// Adds a check-in through the repository alone, with no handler to refuse it
// first.
async fn add_as(
    pool: &PgPool,
    session: uuid::Uuid,
    source: CheckInSource,
    account: uuid::Uuid,
    callsign: &str,
    check_in_id: uuid::Uuid,
) -> AddCheckInOutcome {
    NetSessionRepo::new(pool.clone())
        .add_check_in(NewCheckIn {
            session_id: session,
            callsign: &parse_callsign(callsign).expect("valid callsign"),
            check_in_id,
            client_event_id: Some(uuid::Uuid::now_v7()),
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(account),
            at_millis: now_millis(),
        })
        .await
        .expect("add call")
}

// `add_as`, for an add that must be appended. Returns the check-in id.
async fn added_as(
    pool: &PgPool,
    session: uuid::Uuid,
    source: CheckInSource,
    account: uuid::Uuid,
    callsign: &str,
) -> uuid::Uuid {
    let check_in_id = uuid::Uuid::now_v7();
    let outcome = add_as(pool, session, source, account, callsign, check_in_id).await;
    assert!(
        matches!(outcome, AddCheckInOutcome::Added(_)),
        "{source:?} add of {callsign}: {outcome:?}"
    );
    check_in_id
}

// The check-in ids on `session`'s roster, in roster order.
async fn roster_ids(pool: &PgPool, session: uuid::Uuid) -> Vec<uuid::Uuid> {
    let events = SessionEventLog::new(pool.clone())
        .events_since(session, 0)
        .await
        .expect("read the log");
    netroll_domain::fold::replay(&events, 0)
        .roster
        .iter()
        .map(|entry| entry.check_in_id)
        .collect()
}

#[tokio::test]
async fn a_second_self_check_in_by_one_account_is_a_duplicate_that_writes_nothing() {
    let (_database, pool) = migrated_pool().await;
    let owner = seed_account(&pool, "self-dup-owner@example.com").await;
    let participant = seed_account(&pool, "self-dup-part@example.com").await;
    let session = seed_live_session(&pool, owner, "tok-self-dup").await.id;
    let first = added_as(
        &pool,
        session,
        CheckInSource::SelfService,
        participant,
        "W1AW",
    )
    .await;
    let written = || async {
        let events = SessionEventLog::new(pool.clone())
            .events_since(session, 0)
            .await
            .expect("read the log")
            .len();
        let updated_at: chrono::DateTime<chrono::Utc> =
            sqlx::query_scalar("SELECT updated_at FROM net_sessions WHERE id = $1")
                .bind(session)
                .fetch_one(&pool)
                .await
                .expect("read updated_at");
        (events, updated_at)
    };
    let before = written().await;
    // So that a committed live-gate write would show as a later `updated_at`.
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;

    // Under another callsign: the rule is one self row per account, whatever it
    // signs.
    let outcome = add_as(
        &pool,
        session,
        CheckInSource::SelfService,
        participant,
        "K2ABC",
        uuid::Uuid::now_v7(),
    )
    .await;

    assert!(
        matches!(outcome, AddCheckInOutcome::Duplicate),
        "{outcome:?}"
    );
    assert_eq!(written().await, before);
    assert_eq!(roster_ids(&pool, session).await, vec![first]);
}

#[tokio::test]
async fn a_self_check_in_after_the_accounts_own_row_was_removed_is_added() {
    let (_database, pool) = migrated_pool().await;
    let owner = seed_account(&pool, "self-again-owner@example.com").await;
    let participant = seed_account(&pool, "self-again-part@example.com").await;
    let session = seed_live_session(&pool, owner, "tok-self-again").await.id;
    let self_service = CheckInSource::SelfService;
    let first = added_as(&pool, session, self_service, participant, "W1AW").await;
    check_out_at(&pool, session, participant, first, now_millis()).await;

    let second = added_as(&pool, session, self_service, participant, "W1AW").await;

    assert_eq!(roster_ids(&pool, session).await, vec![second]);
}

#[tokio::test]
async fn a_self_check_in_is_added_beside_another_accounts_own_row() {
    let (_database, pool) = migrated_pool().await;
    let owner = seed_account(&pool, "self-other-owner@example.com").await;
    let one = seed_account(&pool, "self-other-one@example.com").await;
    let two = seed_account(&pool, "self-other-two@example.com").await;
    let session = seed_live_session(&pool, owner, "tok-self-other").await.id;
    let first = added_as(&pool, session, CheckInSource::SelfService, one, "W1AW").await;

    let second = added_as(&pool, session, CheckInSource::SelfService, two, "W1AW").await;

    assert_eq!(roster_ids(&pool, session).await, vec![first, second]);
}

#[tokio::test]
async fn a_self_check_in_is_added_while_the_account_is_in_another_session() {
    let (_database, pool) = migrated_pool().await;
    let owner = seed_account(&pool, "self-two-owner@example.com").await;
    let participant = seed_account(&pool, "self-two-part@example.com").await;
    let one = seed_live_session(&pool, owner, "tok-self-two-a").await.id;
    let two = seed_live_session(&pool, owner, "tok-self-two-b").await.id;
    let self_service = CheckInSource::SelfService;
    let in_one = added_as(&pool, one, self_service, participant, "W1AW").await;

    let in_two = added_as(&pool, two, self_service, participant, "W1AW").await;

    assert_eq!(roster_ids(&pool, one).await, vec![in_one]);
    assert_eq!(roster_ids(&pool, two).await, vec![in_two]);
}

#[tokio::test]
async fn a_self_check_in_is_added_where_staff_already_logged_that_callsign() {
    let (_database, pool) = migrated_pool().await;
    let owner = seed_account(&pool, "self-staffed-owner@example.com").await;
    let participant = seed_account(&pool, "self-staffed-part@example.com").await;

    for (logger, token) in [(owner, "tok-staffed-a"), (participant, "tok-staffed-b")] {
        let session = seed_live_session(&pool, owner, token).await.id;
        let staffed = added_as(&pool, session, CheckInSource::Staff, logger, "W1AW").await;

        let own = added_as(
            &pool,
            session,
            CheckInSource::SelfService,
            participant,
            "W1AW",
        )
        .await;

        assert_eq!(roster_ids(&pool, session).await, vec![staffed, own]);
    }
}

#[tokio::test]
async fn staff_check_ins_are_added_beside_the_operators_own_row_and_each_other() {
    let (_database, pool) = migrated_pool().await;
    let operator = seed_account(&pool, "staff-dup-operator@example.com").await;
    let session = seed_live_session(&pool, operator, "tok-staff-dup").await.id;
    let own = added_as(&pool, session, CheckInSource::SelfService, operator, "W1AW").await;

    let first = added_as(&pool, session, CheckInSource::Staff, operator, "W1AW").await;
    let second = added_as(&pool, session, CheckInSource::Staff, operator, "W1AW").await;

    assert_eq!(roster_ids(&pool, session).await, vec![own, first, second]);
}

#[tokio::test]
async fn editing_a_check_in_on_a_closed_session_is_refused_not_live() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "edit-closed@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add");
    sessions
        .close(row.id, started_at + 2_000, Some(actor))
        .await
        .expect("close");

    let outcome = sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 1,
            callsign: &parse_callsign("W1AX").expect("valid"),
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 3_000,
        })
        .await
        .expect("edit call");
    assert!(matches!(outcome, EditCheckInOutcome::NotLive));
}

#[tokio::test]
async fn add_check_in_round_trips_signal_report_and_staying_through_the_fold() {
    // A report + staying-for-comments persist in the JSONB
    // payload and fold back onto the roster entry — end-to-end through the
    // adapter's serde seam.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "checkin-report@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let check_in_id = uuid::Uuid::now_v7();
    let callsign = parse_callsign("W1AW").expect("valid callsign");
    let report = parse_signal_report("599")
        .expect("valid report")
        .expect("non-blank");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id,
            client_event_id: None,
            signal_report: Some(&report),
            staying: StayingStatus::StayingForComments,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add check-in");

    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.roster.len(), 1);
    assert_eq!(
        state.roster[0].signal_report.as_ref().map(|r| r.as_str()),
        Some("599")
    );
    assert_eq!(state.roster[0].staying, StayingStatus::StayingForComments);

    // The stored JSONB carries the camelCase signalReport + the kebab staying
    // token — the wire seam is genuinely camelCase (not just "it decoded").
    let raw: String = sqlx::query_scalar(
        "SELECT payload::text FROM session_events WHERE session_id = $1 AND seq = 2",
    )
    .bind(row.id)
    .fetch_one(&pool)
    .await
    .expect("read raw payload");
    assert!(
        raw.contains("signalReport"),
        "expected signalReport key, got {raw}"
    );
    assert!(
        raw.contains("staying-for-comments"),
        "expected staying token, got {raw}"
    );
}

#[tokio::test]
async fn add_check_in_without_a_report_omits_the_key_and_defaults_staying() {
    // Regression: a callsign-only add (no report, default
    // staying) omits signalReport from the JSON (the omit-optional rule) and
    // folds to in-and-out — the callsign-only shape is preserved.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "checkin-noreport@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let callsign = parse_callsign("W1AW").expect("valid callsign");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add check-in");

    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.roster[0].signal_report, None);
    assert_eq!(state.roster[0].staying, StayingStatus::InAndOut);

    let raw: String = sqlx::query_scalar(
        "SELECT payload::text FROM session_events WHERE session_id = $1 AND seq = 2",
    )
    .bind(row.id)
    .fetch_one(&pool)
    .await
    .expect("read raw payload");
    assert!(
        !raw.contains("signalReport"),
        "signalReport is omitted when absent, got {raw}"
    );
}

#[tokio::test]
async fn a_historical_field_less_checkin_payload_folds_to_defaults() {
    // A checkin.added row written before those fields has no
    // signalReport/staying keys in its JSONB. On read it MUST decode to
    // staying = in-and-out, signal_report = None — never a decode error (the
    // additive-compat replay guarantee). Simulated by stripping both
    // keys from a freshly-written payload.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "checkin-legacy@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let callsign = parse_callsign("W1AW").expect("valid callsign");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: Some(
                &parse_signal_report("599")
                    .expect("valid")
                    .expect("non-blank"),
            ),
            staying: StayingStatus::StayingForComments,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add check-in");

    // Strip the two keys to reproduce a legacy field-less payload.
    sqlx::query(
        "UPDATE session_events SET payload = (payload - 'staying' - 'signalReport')
         WHERE session_id = $1 AND seq = 2",
    )
    .bind(row.id)
    .execute(&pool)
    .await
    .expect("strip 4.3 keys");

    // The decode does not fail and folds to the defaults.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.roster.len(), 1);
    assert_eq!(state.roster[0].signal_report, None);
    assert_eq!(state.roster[0].staying, StayingStatus::InAndOut);
}

#[tokio::test]
async fn add_check_in_with_a_duplicate_client_event_id_is_idempotent_and_appends_no_second_event() {
    // A second add with the SAME (session, clientEventId) — even
    // with a fresh check_in_id — hits the partial unique idempotency index and
    // resolves to Duplicate, appending no phantom second checkin.added. The
    // in-txn last_seq bump is reverted (gapless), so the session stays at seq 2.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "checkin-dup@example.com").await;
    let started_at = now_millis();
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let callsign = parse_callsign("W1AW").expect("valid callsign");
    let client_event_id = uuid::Uuid::now_v7();

    let first = sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: Some(client_event_id),
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("first add");
    assert!(
        matches!(first, AddCheckInOutcome::Added(_)),
        "the first optimistic add is Added, got {first:?}"
    );

    // A DISTINCT check_in_id but the SAME clientEventId — the double-submit shape.
    let second = sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: Some(client_event_id),
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 2_000,
        })
        .await
        .expect("second add returns an outcome, not a db error");
    assert!(
        matches!(second, AddCheckInOutcome::Duplicate),
        "the second add with the same clientEventId is Duplicate, got {second:?}"
    );

    // Exactly one checkin.added; the log folds to a single roster row; seq is 2.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    let checkins = events
        .iter()
        .filter(|e| matches!(e.body, SessionEventBody::CheckinAdded { .. }))
        .count();
    assert_eq!(
        checkins, 1,
        "no phantom second checkin.added for the dup id"
    );
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.roster.len(), 1);
    let found = sessions
        .find(row.id)
        .await
        .expect("find")
        .expect("session exists");
    assert_eq!(
        found.last_seq, 2,
        "the reverted dup append left seq gapless at 2"
    );
}

#[tokio::test]
async fn add_check_in_on_a_closed_session_is_not_live_and_appends_nothing() {
    // The atomic `AND lifecycle = 'live'` guard is the
    // real authority — a closed session refuses the add with no phantom event.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "checkin-closed@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, None, None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    match sessions
        .close(row.id, started_at + 1_000, None)
        .await
        .expect("close")
    {
        CloseOutcome::Closed(_) => {}
        other => panic!("expected Closed, got {other:?}"),
    };

    let callsign = parse_callsign("W1AW").expect("valid callsign");
    let outcome = sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: None,
            at_millis: started_at + 2_000,
        })
        .await
        .expect("add_check_in returns an outcome, not a db error, on a closed session");
    assert!(
        matches!(outcome, AddCheckInOutcome::NotLive),
        "a closed session refuses the add as NotLive, got {outcome:?}"
    );

    let events = log.events_since(row.id, 0).await.expect("read the log");
    let checkins = events
        .iter()
        .filter(|e| matches!(e.body, SessionEventBody::CheckinAdded { .. }))
        .count();
    assert_eq!(checkins, 0, "no phantom checkin.added on a closed session");
}

#[tokio::test]
async fn add_check_in_on_a_missing_session_is_the_missing_outcome() {
    let (_database, pool) = migrated_pool().await;
    let sessions = NetSessionRepo::new(pool);
    let callsign = parse_callsign("W1AW").expect("valid callsign");
    let outcome = sessions
        .add_check_in(NewCheckIn {
            session_id: uuid::Uuid::now_v7(),
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: None,
            at_millis: now_millis(),
        })
        .await
        .expect("add_check_in returns an outcome, not a db error, for a missing session");
    assert!(
        matches!(outcome, AddCheckInOutcome::Missing),
        "adding a check-in to a nonexistent session surfaces Missing, got {outcome:?}"
    );
}

#[tokio::test]
async fn two_check_ins_append_two_rows_and_a_repeat_id_never_grows_the_roster() {
    // Two distinct check_in_ids fold to a two-row roster;
    // a duplicate check_in_id at an advancing seq is inert in the fold (the
    // shipped entity-level dedupe — no new dedupe logic).
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "checkin-dupe@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, None, None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let id_a = uuid::Uuid::now_v7();
    let id_b = uuid::Uuid::now_v7();
    let call_a = parse_callsign("n1ale").expect("valid callsign");
    let call_b = parse_callsign("k2xyz").expect("valid callsign");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &call_a,
            check_in_id: id_a,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: None,
            at_millis: started_at + 1_000,
        })
        .await
        .expect("first check-in");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &call_b,
            check_in_id: id_b,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: None,
            at_millis: started_at + 2_000,
        })
        .await
        .expect("second check-in");

    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.roster.len(), 2, "two distinct check-ins, two rows");

    // Idempotency confirm: folding a duplicate of id_a at an advancing seq
    // leaves the roster length unchanged (the shipped dedupe, not new logic).
    let dup = SessionEvent {
        seq: 99,
        actor_id: None,
        at: started_at + 3_000,
        body: SessionEventBody::CheckinAdded {
            check_in_id: id_a,
            callsign: call_a.clone(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
        },
    };
    let after_dup = netroll_domain::fold::fold(state, &dup);
    assert_eq!(
        after_dup.roster.len(),
        2,
        "a repeated check_in_id is inert in the fold — the roster does not grow"
    );
}
