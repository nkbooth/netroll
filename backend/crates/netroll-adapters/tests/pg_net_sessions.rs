// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! A session from its start to its close: the event log, control, frequency and the
//! net note.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::net_sessions::NetSessionRepo;
use netroll_adapters::pg::session_events::SessionEventLog;
use netroll_domain::callsign::parse_callsign;
use netroll_domain::check_in::{CheckInSource, StayingStatus};
use netroll_domain::event::{SessionEvent, SessionEventBody};
use netroll_domain::fold::{ControlState, SessionLifecycle};
use netroll_domain::ports::live::{
    AddCheckInOutcome, ChangeFrequencyOutcome, ClaimControlOutcome, CloseOutcome, HandoffOutcome,
    NewCheckIn, NoteOutcome, ResumeOutcome, StallOutcome, StartOutcome,
};
use pg_fixtures::{
    migrated_pool, now_millis, sample_connections, sample_fields, seed_account, seed_definition,
    start_live_session,
};
use sqlx::PgPool;

/// Creates a definition and a started session from it, returning the session
/// repo, the event log, and the new session id — the shared arrange step.
async fn seed_session(pool: &PgPool) -> (NetSessionRepo, SessionEventLog, uuid::Uuid) {
    let defs = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(pool, "session-owner@example.com").await;
    let definition = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-session",
            now_millis(),
        )
        .await
        .expect("create definition");
    let sessions = NetSessionRepo::new(pool.clone());
    let session = sessions
        .create(&definition, now_millis())
        .await
        .expect("create session");
    let log = SessionEventLog::new(pool.clone());
    (sessions, log, session.id)
}

#[tokio::test]
async fn concurrent_appends_to_one_session_assign_a_gapless_1_to_n_seq_set() {
    let (_database, pool) = migrated_pool().await;
    let (_sessions, log, session) = seed_session(&pool).await;

    // N truly-concurrent appends to ONE session. The row lock the in-txn
    // `last_seq` bump takes must serialize them so the assigned seq set is
    // exactly 1..=N — no gaps, no duplicates (the concurrency crux).
    const N: u64 = 50;
    let mut handles = Vec::new();
    for _ in 0..N {
        let log = log.clone();
        handles.push(tokio::spawn(async move {
            log.append(
                session,
                &SessionEventBody::FrequencyChanged {
                    connection_id: uuid::Uuid::from_u128(9),
                    operating_frequency_hz: 7_200_000,
                },
                None,
                now_millis(),
            )
            .await
        }));
    }

    let mut returned = Vec::new();
    for handle in handles {
        let event = handle
            .await
            .expect("append task joins")
            .expect("each concurrent append succeeds");
        returned.push(event.seq);
    }
    returned.sort_unstable();
    let expected: Vec<u64> = (1..=N).collect();
    assert_eq!(
        returned, expected,
        "the returned seq set is exactly 1..=N under concurrency"
    );

    let persisted: Vec<u64> = log
        .events_since(session, 0)
        .await
        .expect("read the whole log")
        .iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(
        persisted, expected,
        "the persisted seqs are 1..=N ascending — gapless, duplicate-free, ordered"
    );
}

#[tokio::test]
async fn each_appended_body_round_trips_through_events_since() {
    let (_database, pool) = migrated_pool().await;
    let (_sessions, log, session) = seed_session(&pool).await;

    let actor = seed_account(&pool, "op-actor@example.com").await;
    let check_in_id = uuid::Uuid::now_v7();
    let client_event_id = uuid::Uuid::now_v7();
    let callsign = parse_callsign("W1AW").expect("valid callsign");

    // One of each of the four bodies: with/without actor, a checkin WITH and a
    // checkin WITHOUT client_event_id, a real Callsign.
    let inputs: Vec<(SessionEventBody, Option<uuid::Uuid>, u64)> = vec![
        (
            SessionEventBody::SessionStarted {
                ncs_callsign: None,
                definition_id: uuid::Uuid::now_v7(),
                definition_version: 3,
            },
            Some(actor),
            1_000,
        ),
        (
            SessionEventBody::FrequencyChanged {
                connection_id: uuid::Uuid::from_u128(9),
                operating_frequency_hz: 7_200_000,
            },
            None,
            2_000,
        ),
        (
            SessionEventBody::CheckinAdded {
                check_in_id,
                callsign: callsign.clone(),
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
            },
            Some(actor),
            3_000,
        ),
        (
            SessionEventBody::CheckinAdded {
                check_in_id: uuid::Uuid::now_v7(),
                callsign: callsign.clone(),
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
            None,
            4_000,
        ),
        (SessionEventBody::SessionClosed, Some(actor), 5_000),
    ];

    let mut appended: Vec<SessionEvent> = Vec::new();
    for (body, actor_id, at) in &inputs {
        appended.push(
            log.append(session, body, *actor_id, *at)
                .await
                .expect("append"),
        );
    }

    let read = log.events_since(session, 0).await.expect("read whole log");
    assert_eq!(read.len(), 5);
    for (i, event) in read.iter().enumerate() {
        assert_eq!(event.seq, (i as u64) + 1, "seq is 1-indexed and monotonic");
        assert_eq!(
            event, &appended[i],
            "each reconstructed event equals what was appended (envelope + body)"
        );
    }

    // The `None` client_event_id is OMITTED from the stored JSON (not stored
    // as null), per the omit-optional-fields wire rule.
    let raw_no_cid: String = sqlx::query_scalar(
        "SELECT payload::text FROM session_events WHERE session_id = $1 AND seq = 4",
    )
    .bind(session)
    .fetch_one(&pool)
    .await
    .expect("read raw payload");
    assert!(
        !raw_no_cid.contains("clientEventId"),
        "clientEventId is omitted from JSON when None, got {raw_no_cid}"
    );

    // The keys that ARE present are genuinely camelCase on the wire (not just
    // "clientEventId happens to be absent") — checks the positive case the
    // omission assertion above cannot: seq=3 is a checkin WITH a
    // client_event_id, so every field name should surface here.
    let raw_with_cid: String = sqlx::query_scalar(
        "SELECT payload::text FROM session_events WHERE session_id = $1 AND seq = 3",
    )
    .bind(session)
    .fetch_one(&pool)
    .await
    .expect("read raw payload");
    for camel_key in ["checkInId", "callsign", "clientEventId"] {
        assert!(
            raw_with_cid.contains(camel_key),
            "expected camelCase key {camel_key} in stored payload, got {raw_with_cid}"
        );
    }
    for snake_key in ["check_in_id", "client_event_id"] {
        assert!(
            !raw_with_cid.contains(snake_key),
            "did not expect snake_case key {snake_key} in stored payload, got {raw_with_cid}"
        );
    }

    // events_since(k) returns strictly seq > k.
    let tail = log.events_since(session, 3).await.expect("tail read");
    assert_eq!(tail.len(), 2, "only seq 4 and 5 are past since=3");
    assert_eq!(tail[0].seq, 4);
    assert_eq!(tail[1].seq, 5);
}

#[tokio::test]
async fn appending_to_a_missing_session_is_row_not_found_not_silent_success() {
    let (_database, pool) = migrated_pool().await;
    let log = SessionEventLog::new(pool);
    let result = log
        .append(
            uuid::Uuid::now_v7(),
            &SessionEventBody::SessionClosed,
            None,
            now_millis(),
        )
        .await;
    assert!(
        matches!(result, Err(sqlx::Error::RowNotFound)),
        "an append to a nonexistent session must surface as RowNotFound, got {result:?}"
    );
}

#[tokio::test]
async fn a_definition_edit_after_session_create_never_mutates_the_session_snapshot() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let sessions = NetSessionRepo::new(pool.clone());
    let owner = seed_account(&pool, "snap-owner@example.com").await;

    let definition = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-snap",
            now_millis(),
        )
        .await
        .expect("create definition");
    assert_eq!(definition.definition_version, 1);

    let session = sessions
        .create(&definition, now_millis())
        .await
        .expect("create session");

    // Edit the SAME definition after the session started: change the title,
    // which bumps definition_version server-side.
    let mut edited = sample_fields();
    edited.title = "Renamed Net".to_owned();
    let updated = defs
        .update(definition.id, &edited, now_millis())
        .await
        .expect("update definition");
    assert_eq!(
        updated.definition_version, 2,
        "the edit bumped the definition version"
    );
    assert_eq!(updated.title, "Renamed Net");

    // The session's frozen snapshot ignores the later edit entirely.
    let found = sessions
        .find(session.id)
        .await
        .expect("find session")
        .expect("session exists");
    assert_eq!(
        found.definition_version, 1,
        "provenance is the version at start, not the edited one"
    );
    assert_eq!(
        found.definition_snapshot.title, "Sunday Traffic Net",
        "the snapshot title is frozen at create, unchanged by the edit"
    );
    assert_eq!(found.definition_id, definition.id);
    assert_eq!(found.lifecycle, SessionLifecycle::Live);
    // The session copies the definition's connection SET by value,
    // ids included, and there is no session-level frequency to compare.
    assert_eq!(
        found
            .definition_snapshot
            .connections
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        definition
            .connections
            .connections()
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        "the snapshot carries the DEFINITION's connection ids, not fresh ones"
    );
    assert_eq!(
        found.last_seq, 0,
        "a freshly-created session has no events yet"
    );
}

#[tokio::test]
async fn find_returns_none_for_an_unknown_session() {
    let (_database, pool) = migrated_pool().await;
    let sessions = NetSessionRepo::new(pool);
    let missing = sessions
        .find(uuid::Uuid::now_v7())
        .await
        .expect("find query");
    assert!(missing.is_none(), "an unknown session id reads as None");
}

/// Counts `net_sessions` rows for one definition — the arrange/assert helper
/// for the one-live-per-definition tests.
async fn session_count_for(pool: &PgPool, definition_id: uuid::Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM net_sessions WHERE definition_id = $1")
        .bind(definition_id)
        .fetch_one(pool)
        .await
        .expect("count sessions for definition")
}

#[tokio::test]
async fn atomic_start_composes_the_row_and_the_first_event_at_seq_1() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "start-owner@example.com").await;
    let actor = seed_account(&pool, "op-actor@example.com").await;

    let row = match sessions
        .start(&definition, Some(actor), None, now_millis())
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    assert_eq!(row.lifecycle, SessionLifecycle::Live);
    assert_eq!(row.definition_id, definition.id);

    // The single first event is the session.started at seq=1 — the row-locked
    // seq bump reused verbatim (last_seq 0 -> 1), no new counter logic.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 1, "start writes exactly the first event");
    assert_eq!(events[0].seq, 1);
    assert_eq!(events[0].actor_id, Some(actor));
    assert!(matches!(
        events[0].body,
        SessionEventBody::SessionStarted { .. }
    ));

    // Folding the log reproduces a Live state — the atomicity invariant: a
    // started session never has a row without its session.started event.
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.lifecycle, SessionLifecycle::Live);
    assert_eq!(state.last_seq, 1);
    // Starting moves no frequency — each connection is on the one
    // the frozen snapshot recorded for it.
    assert!(state.connection_frequencies.is_empty());

    // The persisted row's counter advanced to 1 in the same transaction.
    let found = sessions
        .find(row.id)
        .await
        .expect("find")
        .expect("session exists");
    assert_eq!(found.last_seq, 1);
    assert_eq!(found.lifecycle, SessionLifecycle::Live);
    assert!(found.closed_at_millis.is_none());
}

#[tokio::test]
async fn find_live_session_id_by_definition_tracks_the_live_window() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) =
        seed_definition(&pool, "live-lookup-owner@example.com").await;

    assert_eq!(
        sessions
            .find_live_session_id_by_definition(definition.id)
            .await
            .expect("query"),
        None,
        "no session started yet"
    );

    let actor = seed_account(&pool, "live-lookup-actor@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    assert_eq!(
        sessions
            .find_live_session_id_by_definition(definition.id)
            .await
            .expect("query"),
        Some(row.id),
        "the My Nets Owned tab's live badge reads this"
    );

    sessions
        .close(row.id, started_at + 1, Some(actor))
        .await
        .expect("close");

    assert_eq!(
        sessions
            .find_live_session_id_by_definition(definition.id)
            .await
            .expect("query"),
        None,
        "a closed session is no longer live"
    );
}

#[tokio::test]
async fn atomic_close_appends_session_closed_and_flips_the_projection() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "close-owner@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, None, None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let closed_at = started_at + 5_000;
    let outcome = sessions
        .close(row.id, closed_at, None)
        .await
        .expect("atomic close");
    assert!(
        matches!(outcome, CloseOutcome::Closed(_)),
        "expected Closed, got {outcome:?}"
    );

    // The session.closed event is appended at the next seq (=2).
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].seq, 2);
    assert!(matches!(events[1].body, SessionEventBody::SessionClosed));

    // The projection columns flipped in the SAME transaction as the append.
    let found = sessions
        .find(row.id)
        .await
        .expect("find")
        .expect("session exists");
    assert_eq!(found.lifecycle, SessionLifecycle::Closed);
    assert_eq!(found.closed_at_millis, Some(closed_at));
    assert_eq!(found.last_seq, 2);

    // The folded log and the projection column agree — they can never diverge.
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.lifecycle, SessionLifecycle::Closed);
    assert_eq!(state.closed_at, Some(closed_at));
}

#[tokio::test]
async fn change_frequency_appends_frequency_changed_naming_the_connection_it_moves() {
    // The guarded live-gate and the `frequency.changed` append commit in ONE
    // transaction, and the
    // event NAMES the snapshot connection it moves.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "freq-owner@example.com").await;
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

    let connection_id = row.definition_snapshot.connections[0].id;
    let changed_at = started_at + 5_000;
    let outcome = sessions
        .change_frequency(row.id, connection_id, 7_200_000, Some(actor), changed_at)
        .await
        .expect("change frequency");
    let event = match outcome {
        ChangeFrequencyOutcome::Changed(event) => event,
        other => panic!("expected Changed, got {other:?}"),
    };
    // The returned event is the exact appended frequency.changed at seq 2.
    assert_eq!(event.seq, 2);
    assert_eq!(event.actor_id, Some(actor));
    assert!(matches!(
        event.body,
        SessionEventBody::FrequencyChanged {
            operating_frequency_hz: 7_200_000,
            ..
        }
    ));

    // Exactly one frequency.changed event appended at the next seq (=2).
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].seq, 2);
    assert!(matches!(
        events[1].body,
        SessionEventBody::FrequencyChanged {
            operating_frequency_hz: 7_200_000,
            ..
        }
    ));

    // The session stays live (a frequency change is not a lifecycle
    // transition) and its FROZEN snapshot is not rewritten — the move
    // lives in the log, and the fold overlays it.
    let found = sessions
        .find(row.id)
        .await
        .expect("find")
        .expect("session exists");
    assert_eq!(found.lifecycle, SessionLifecycle::Live);
    assert_eq!(found.last_seq, 2);
    assert_eq!(
        found.definition_snapshot.connections[0].planned_frequency_hz,
        Some(14_230_000),
        "a running session's stored snapshot is never rewritten"
    );

    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(
        state.connection_frequencies.get(&connection_id),
        Some(&7_200_000)
    );
    assert_eq!(state.lifecycle, SessionLifecycle::Live);
}

#[tokio::test]
async fn changing_the_frequency_of_a_connection_this_session_never_froze_is_refused() {
    // The event names a connection, so a name the session's own
    // snapshot does not carry must be refused — a frequency written against it
    // would be invisible on every surface, because every one renders that set.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "freq-unknown@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, None, None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let outcome = sessions
        .change_frequency(
            row.id,
            uuid::Uuid::from_u128(0xDEAD),
            7_200_000,
            None,
            started_at + 1_000,
        )
        .await
        .expect("change_frequency returns an outcome, not a db error");
    assert!(
        matches!(outcome, ChangeFrequencyOutcome::ConnectionUnknown),
        "got {outcome:?}"
    );
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(events.len(), 1, "no phantom frequency.changed was appended");
}

#[tokio::test]
async fn changing_frequency_on_a_closed_session_is_not_live_and_appends_nothing() {
    // The atomic `AND lifecycle = 'live'` guard is the
    // real authority — a closed session refuses the change with no phantom
    // event, exactly like `close`'s guarded write.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "freq-closed@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, None, None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let closed = match sessions
        .close(row.id, started_at + 1_000, None)
        .await
        .expect("close")
    {
        CloseOutcome::Closed(event) => event,
        other => panic!("expected Closed, got {other:?}"),
    };
    assert_eq!(closed.seq, 2);

    let connection_id = row.definition_snapshot.connections[0].id;
    let outcome = sessions
        .change_frequency(row.id, connection_id, 7_200_000, None, started_at + 2_000)
        .await
        .expect("change_frequency returns an outcome, not a db error, on a closed session");
    assert!(
        matches!(outcome, ChangeFrequencyOutcome::NotLive),
        "a closed session refuses the change as NotLive, got {outcome:?}"
    );

    // No frequency.changed event was appended, and the frequency is unchanged.
    let events = log.events_since(row.id, 0).await.expect("read the log");
    let freq_events = events
        .iter()
        .filter(|e| matches!(e.body, SessionEventBody::FrequencyChanged { .. }))
        .count();
    assert_eq!(
        freq_events, 0,
        "no phantom frequency.changed on a closed session"
    );
    let found = sessions
        .find(row.id)
        .await
        .expect("find")
        .expect("session exists");
    assert_eq!(
        found.lifecycle,
        SessionLifecycle::Closed,
        "frequency frozen"
    );
}

#[tokio::test]
async fn changing_frequency_on_a_missing_session_is_the_missing_outcome() {
    let (_database, pool) = migrated_pool().await;
    let sessions = NetSessionRepo::new(pool);
    let outcome = sessions
        .change_frequency(
            uuid::Uuid::now_v7(),
            uuid::Uuid::now_v7(),
            7_200_000,
            None,
            now_millis(),
        )
        .await
        .expect("change_frequency returns an outcome, not a db error, for a missing session");
    assert!(
        matches!(outcome, ChangeFrequencyOutcome::Missing),
        "changing frequency on a nonexistent session surfaces Missing, got {outcome:?}"
    );
}

#[tokio::test]
async fn set_net_note_appends_and_folds_the_note_and_is_a_noop_when_unchanged() {
    // Set_net_note appends session.note-set and folds the note;
    // setting the SAME value again is a NoOp with no second append.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "note-owner@example.com").await;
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
    let note = netroll_domain::check_in::parse_note("weekly traffic net")
        .expect("valid")
        .expect("non-blank");
    let outcome = sessions
        .set_net_note(row.id, Some(note.clone()), Some(actor), started_at + 1_000)
        .await
        .expect("net-note call");
    assert!(matches!(outcome, NoteOutcome::Set(_)));
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(
        netroll_domain::fold::replay(&events, 0)
            .net_note
            .as_ref()
            .map(|n| n.as_str()),
        Some("weekly traffic net")
    );

    // Setting the SAME note again short-circuits with NoOp (no churn).
    let before = log.events_since(row.id, 0).await.expect("log").len();
    let again = sessions
        .set_net_note(row.id, Some(note), Some(actor), started_at + 2_000)
        .await
        .expect("net-note call");
    assert!(matches!(again, NoteOutcome::NoOp));
    let after = log.events_since(row.id, 0).await.expect("log").len();
    assert_eq!(before, after, "no append for an unchanged note");
}

#[tokio::test]
async fn closing_a_missing_session_is_the_missing_outcome() {
    let (_database, pool) = migrated_pool().await;
    let sessions = NetSessionRepo::new(pool);
    let outcome = sessions
        .close(uuid::Uuid::now_v7(), now_millis(), None)
        .await
        .expect("close returns an outcome, not a db error, for a missing session");
    assert!(
        matches!(outcome, CloseOutcome::Missing),
        "closing a nonexistent session surfaces Missing, got {outcome:?}"
    );
}

#[tokio::test]
async fn starting_a_session_for_an_archived_definition_is_refused_by_the_adapter() {
    // The adapter's own guarded INSERT
    // must refuse an archived definition on its OWN authority, independent of
    // whatever pre-flight check the HTTP handler layers on top — this is what
    // closes the TOCTOU race where a definition archives between the
    // handler's read and the write.
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "archived-start@example.com").await;
    let defs = NetDefinitionRepo::new(pool.clone());
    assert!(
        defs.archive(definition.id, now_millis())
            .await
            .expect("archive"),
        "archive succeeds"
    );

    let outcome = sessions
        .start(&definition, None, None, now_millis())
        .await
        .expect("start returns an outcome, not a db error, for an archived definition");
    assert!(
        matches!(outcome, StartOutcome::DefinitionArchived),
        "expected DefinitionArchived, got {outcome:?}"
    );
    assert_eq!(
        session_count_for(&pool, definition.id).await,
        0,
        "no session row is left behind by a refused start"
    );
}

#[tokio::test]
async fn a_second_start_for_an_already_live_definition_is_refused_as_already_live() {
    // A definition may have at
    // most one concurrently-live session — the partial unique index
    // (net_sessions_one_live_per_definition) is the enforcement, not just a
    // documented forward item.
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "double-start@example.com").await;

    let first = sessions
        .start(&definition, None, None, now_millis())
        .await
        .expect("first start");
    assert!(matches!(first, StartOutcome::Started(_)));

    let second = sessions
        .start(&definition, None, None, now_millis())
        .await
        .expect("second start returns an outcome, not a db error");
    assert!(
        matches!(second, StartOutcome::AlreadyLive),
        "expected AlreadyLive, got {second:?}"
    );
    assert_eq!(
        session_count_for(&pool, definition.id).await,
        1,
        "the refused second start leaves exactly one session row"
    );
}

#[tokio::test]
async fn concurrent_closes_of_the_same_session_only_one_succeeds_and_only_one_event_is_appended() {
    // A check-then-act race between the
    // HTTP handler's stale pre-flight lifecycle read and the actual write
    // could otherwise let two racing close requests both append
    // `session.closed`. The guarded UPDATE (`WHERE lifecycle = 'live'`)
    // closes this: under real concurrent access, exactly one request's close
    // succeeds and the other observes `NotLive` with no event appended.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "concurrent-close@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, None, None, started_at)
        .await
        .expect("atomic start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let session_id = row.id;
    let a = {
        let sessions = sessions.clone();
        tokio::spawn(async move {
            sessions
                .close(session_id, started_at + 1_000, None)
                .await
                .expect("close a")
        })
    };
    let b = {
        let sessions = sessions.clone();
        tokio::spawn(async move {
            sessions
                .close(session_id, started_at + 2_000, None)
                .await
                .expect("close b")
        })
    };
    let (outcome_a, outcome_b) = (
        a.await.expect("task a joins"),
        b.await.expect("task b joins"),
    );

    let outcomes = [&outcome_a, &outcome_b];
    let closed_count = outcomes
        .iter()
        .filter(|o| matches!(o, CloseOutcome::Closed(_)))
        .count();
    let not_live_count = outcomes
        .iter()
        .filter(|o| matches!(o, CloseOutcome::NotLive))
        .count();
    assert_eq!(
        closed_count, 1,
        "exactly one of the two concurrent closes wins, got {outcome_a:?} / {outcome_b:?}"
    );
    assert_eq!(
        not_live_count, 1,
        "the other concurrent close loses the race as NotLive, got {outcome_a:?} / {outcome_b:?}"
    );

    let events = log.events_since(session_id, 0).await.expect("read the log");
    let closed_events = events
        .iter()
        .filter(|e| matches!(e.body, SessionEventBody::SessionClosed))
        .count();
    assert_eq!(
        closed_events, 1,
        "only ONE session.closed event was appended despite two concurrent close calls"
    );
}

#[tokio::test]
async fn create_and_append_public_methods_are_unchanged_by_the_tx_core_refactor() {
    // Regression: the *_in_tx refactor must be transparent — create still writes
    // a live row at last_seq 0, and a subsequent standalone append still assigns
    // seq 1 exactly as before.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "regress-owner@example.com").await;

    let created = sessions
        .create(&definition, now_millis())
        .await
        .expect("create session");
    assert_eq!(created.lifecycle, SessionLifecycle::Live);
    assert_eq!(created.last_seq, 0, "create alone writes no events");

    let event = log
        .append(
            created.id,
            &SessionEventBody::SessionStarted {
                ncs_callsign: None,
                definition_id: definition.id,
                definition_version: definition.definition_version,
            },
            None,
            now_millis(),
        )
        .await
        .expect("append");
    assert_eq!(event.seq, 1, "the first standalone append is seq 1");

    let found = sessions
        .find(created.id)
        .await
        .expect("find")
        .expect("exists");
    assert_eq!(found.last_seq, 1);
}

#[tokio::test]
async fn start_records_the_starter_as_active_ncs_and_defaults_to_active() {
    let (_database, pool) = migrated_pool().await;
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let (sessions, _log, session) = start_live_session(&pool, "d2-active@example.com", actor).await;

    let row = sessions.find(session).await.expect("find").expect("exists");
    // The starter is the initial active NCS; control_state defaults active.
    assert_eq!(row.active_ncs_account_id, Some(actor));
    assert_eq!(row.control_state, ControlState::Active);
    assert_eq!(row.stalled_at_millis, None);
}

#[tokio::test]
async fn stall_flips_control_state_and_appends_exactly_one_ncs_stalled_idempotently() {
    let (_database, pool) = migrated_pool().await;
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let (sessions, log, session) = start_live_session(&pool, "stall@example.com", actor).await;
    let stalled_at = now_millis() + 90_000;

    let event = match sessions.stall(session, stalled_at).await.expect("stall") {
        StallOutcome::Stalled(event) => event,
        other => panic!("expected Stalled, got {other:?}"),
    };
    assert!(matches!(event.body, SessionEventBody::NcsStalled));
    assert_eq!(event.actor_id, None, "stall is system-originated");

    let row = sessions.find(session).await.expect("find").expect("exists");
    assert_eq!(row.control_state, ControlState::Stalled);
    assert_eq!(row.stalled_at_millis, Some(stalled_at));
    // Lifecycle is UNTOUCHED — a stalled session is still Live.
    assert_eq!(row.lifecycle, SessionLifecycle::Live);

    // A second stall tick is idempotent: no second event, still one ncs.stalled.
    assert!(matches!(
        sessions
            .stall(session, stalled_at + 30_000)
            .await
            .expect("stall again"),
        StallOutcome::NotApplicable
    ));
    let events = log.events_since(session, 0).await.expect("read log");
    let stall_count = events
        .iter()
        .filter(|e| matches!(e.body, SessionEventBody::NcsStalled))
        .count();
    assert_eq!(stall_count, 1, "exactly one ncs.stalled despite two ticks");
}

#[tokio::test]
async fn resume_returns_a_stalled_session_to_active_under_the_same_ncs() {
    let (_database, pool) = migrated_pool().await;
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let (sessions, _log, session) = start_live_session(&pool, "resume@example.com", actor).await;
    sessions
        .stall(session, now_millis() + 90_000)
        .await
        .expect("stall");

    let event = match sessions
        .resume(session, now_millis() + 100_000)
        .await
        .expect("resume")
    {
        ResumeOutcome::Resumed(event) => event,
        other => panic!("expected Resumed, got {other:?}"),
    };
    assert!(matches!(event.body, SessionEventBody::NcsResumed));

    let row = sessions.find(session).await.expect("find").expect("exists");
    assert_eq!(row.control_state, ControlState::Active);
    assert_eq!(row.stalled_at_millis, None);
    assert_eq!(
        row.active_ncs_account_id,
        Some(actor),
        "resume keeps the original NCS"
    );

    // Resume on an already-active session is a no-op.
    assert!(matches!(
        sessions
            .resume(session, now_millis())
            .await
            .expect("resume again"),
        ResumeOutcome::NotApplicable
    ));
}

#[tokio::test]
async fn claim_control_transfers_a_stalled_session_and_refuses_on_a_non_stalled_one() {
    let (_database, pool) = migrated_pool().await;
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let claimer = seed_account(&pool, "claimer@example.com").await;
    let (sessions, _log, session) = start_live_session(&pool, "claim@example.com", actor).await;

    // A claim on a NON-stalled session is refused with no event (409 later).
    assert!(matches!(
        sessions
            .claim_control(session, claimer, None, now_millis())
            .await
            .expect("claim active"),
        ClaimControlOutcome::NotStalled
    ));

    sessions
        .stall(session, now_millis() + 90_000)
        .await
        .expect("stall");
    let event = match sessions
        .claim_control(session, claimer, None, now_millis() + 95_000)
        .await
        .expect("claim stalled")
    {
        ClaimControlOutcome::Claimed(event) => event,
        other => panic!("expected Claimed, got {other:?}"),
    };
    assert!(matches!(
        event.body,
        SessionEventBody::ControlHandedOff { new_ncs_account_id, .. } if new_ncs_account_id == claimer
    ));
    assert_eq!(event.actor_id, Some(claimer));

    let row = sessions.find(session).await.expect("find").expect("exists");
    assert_eq!(
        row.active_ncs_account_id,
        Some(claimer),
        "claimer is the new active NCS"
    );
    assert_eq!(
        row.control_state,
        ControlState::Active,
        "the net resumes under the claimer"
    );
}

#[tokio::test]
async fn hand_off_moves_control_only_for_the_current_active_ncs_on_a_healthy_session() {
    let (_database, pool) = migrated_pool().await;
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let target = seed_account(&pool, "handoff-target@example.com").await;
    let interloper = uuid::Uuid::now_v7();
    let (sessions, _log, session) = start_live_session(&pool, "handoff@example.com", actor).await;

    // A non-active-NCS caller cannot hand off (the guard matches zero rows).
    assert!(matches!(
        sessions
            .hand_off(session, interloper, target, None, now_millis())
            .await
            .expect("handoff by other"),
        HandoffOutcome::NotApplicable
    ));

    let event = match sessions
        .hand_off(session, actor, target, None, now_millis() + 1_000)
        .await
        .expect("handoff by active ncs")
    {
        HandoffOutcome::HandedOff(event) => event,
        other => panic!("expected HandedOff, got {other:?}"),
    };
    assert!(matches!(
        event.body,
        SessionEventBody::ControlHandedOff { new_ncs_account_id, .. } if new_ncs_account_id == target
    ));
    assert_eq!(
        event.actor_id,
        Some(actor),
        "the handing-off NCS is the actor"
    );

    let row = sessions.find(session).await.expect("find").expect("exists");
    assert_eq!(row.active_ncs_account_id, Some(target));
    // Voluntary handoff keeps the net Active — stream uninterrupted.
    assert_eq!(row.control_state, ControlState::Active);
}

#[tokio::test]
async fn a_stalled_session_freezes_every_roster_and_frequency_mutation() {
    let (_database, pool) = migrated_pool().await;
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let (sessions, log, session) = start_live_session(&pool, "freeze@example.com", actor).await;
    sessions
        .stall(session, now_millis() + 90_000)
        .await
        .expect("stall");
    let seq_before = log.events_since(session, 0).await.expect("read log").len();

    // A check-in on a stalled session is refused (NotLive outcome — the guard's
    // AND control_state='active' matched zero rows) with NO event appended.
    let callsign = parse_callsign("W1AW").expect("valid");
    let add = sessions
        .add_check_in(NewCheckIn {
            session_id: session,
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
            at_millis: now_millis() + 91_000,
        })
        .await
        .expect("add attempt");
    assert!(
        matches!(add, AddCheckInOutcome::NotLive),
        "roster frozen while stalled"
    );

    // A frequency change is likewise frozen.
    let freq = sessions
        .change_frequency(
            session,
            uuid::Uuid::now_v7(),
            7_200_000,
            Some(actor),
            now_millis() + 92_000,
        )
        .await
        .expect("freq attempt");
    assert!(
        matches!(freq, ChangeFrequencyOutcome::NotLive),
        "frequency frozen while stalled"
    );

    let seq_after = log.events_since(session, 0).await.expect("read log").len();
    assert_eq!(
        seq_before, seq_after,
        "no phantom events minted while frozen"
    );

    // After a resume the roster is writable again — the freeze was control-state
    // scoped, not a lifecycle close.
    sessions
        .resume(session, now_millis() + 100_000)
        .await
        .expect("resume");
    let add_after = sessions
        .add_check_in(NewCheckIn {
            session_id: session,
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
            at_millis: now_millis() + 101_000,
        })
        .await
        .expect("add after resume");
    assert!(
        matches!(add_after, AddCheckInOutcome::Added(_)),
        "writable again after resume"
    );
}

#[tokio::test]
async fn list_live_control_states_reports_the_denormalized_snapshot_for_the_sweep() {
    let (_database, pool) = migrated_pool().await;
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let (sessions, _log, live) = start_live_session(&pool, "sweep-live@example.com", actor).await;
    let stall_actor = seed_account(&pool, "sweep-stall-actor@example.com").await;
    let (sessions2, _log2, stalled) =
        start_live_session(&pool, "sweep-stalled@example.com", stall_actor).await;
    let stalled_at = now_millis() + 90_000;
    sessions2.stall(stalled, stalled_at).await.expect("stall");

    let mut states = sessions
        .list_live_control_states()
        .await
        .expect("list live control");
    states.sort_by_key(|s| s.session_id);
    let live_snap = states
        .iter()
        .find(|s| s.session_id == live)
        .expect("live present");
    let stalled_snap = states
        .iter()
        .find(|s| s.session_id == stalled)
        .expect("stalled present");

    assert_eq!(live_snap.control_state, ControlState::Active);
    assert_eq!(live_snap.active_ncs_account_id, Some(actor));
    assert_eq!(live_snap.stalled_at_millis, None);

    assert_eq!(stalled_snap.control_state, ControlState::Stalled);
    assert_eq!(stalled_snap.stalled_at_millis, Some(stalled_at));
}

#[tokio::test]
async fn auto_close_reuses_the_shipped_close_guard_and_is_idempotent_from_stalled() {
    let (_database, pool) = migrated_pool().await;
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let (sessions, log, session) = start_live_session(&pool, "autoclose@example.com", actor).await;
    sessions
        .stall(session, now_millis() + 90_000)
        .await
        .expect("stall");

    // Auto-close is the shipped close write with actor_id=None (system-originated),
    // exempt from the control-state freeze: it closes a stalled session.
    let closed_at = now_millis() + 900_000;
    assert!(matches!(
        sessions
            .close(session, closed_at, None)
            .await
            .expect("auto close"),
        CloseOutcome::Closed(_)
    ));
    let row = sessions.find(session).await.expect("find").expect("exists");
    assert_eq!(row.lifecycle, SessionLifecycle::Closed);

    // A second close is idempotent (NotLive) — no second session.closed.
    assert!(matches!(
        sessions
            .close(session, closed_at + 1, None)
            .await
            .expect("second close"),
        CloseOutcome::NotLive
    ));
    let closes = log
        .events_since(session, 0)
        .await
        .expect("read log")
        .iter()
        .filter(|e| matches!(e.body, SessionEventBody::SessionClosed))
        .count();
    assert_eq!(closes, 1, "exactly one session.closed");
}
