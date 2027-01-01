// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The order of the roster: arrangements, the worked cursor and the worked-sink mode.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::net_sessions::NetSessionRepo;
use netroll_adapters::pg::session_events::SessionEventLog;
use netroll_domain::arrange::ArrangeRefusal;
use netroll_domain::callsign::parse_callsign;
use netroll_domain::check_in::{CheckInSource, Precedence, StayingStatus};
use netroll_domain::ports::live::{
    AddCheckInOutcome, ArrangeOutcome, CheckInEdit, NewCheckIn, OrderModeOutcome, ReorderOutcome,
    StartOutcome, WorkedStationOutcome,
};
use pg_fixtures::{
    event_kinds, folded_order, migrated_pool, now_millis, seed_account, seed_definition,
    seed_live_roster,
};

#[tokio::test]
async fn reorder_roster_appends_a_precedence_arrangement_and_orders_by_precedence() {
    // Reorder_roster folds the log, computes the stable
    // Emergency->Priority->Routine order, and appends it as a `roster.arranged`
    // with `arranged: false`, so the same event clears any arrangement.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "reorder-owner@example.com").await;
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
    // Add three routine check-ins in order A, B, C.
    let mut ids = Vec::new();
    for (i, call) in ["W1AW", "N1CCK", "K1XYZ"].iter().enumerate() {
        let id = uuid::Uuid::now_v7();
        ids.push(id);
        sessions
            .add_check_in(NewCheckIn {
                session_id: row.id,
                callsign: &parse_callsign(call).expect("valid"),
                check_in_id: id,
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
                at_millis: started_at + 1_000 + i as u64,
            })
            .await
            .expect("add");
    }
    // Promote the LAST one (C) to Emergency.
    sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id: ids[2],
            expected_version: 1,
            callsign: &parse_callsign("K1XYZ").expect("valid"),
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Emergency,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 2_000,
        })
        .await
        .expect("edit");

    let outcome = sessions
        .reorder_roster(row.id, Some(actor), started_at + 3_000)
        .await
        .expect("reorder call");
    let event = match outcome {
        ReorderOutcome::Reordered(event) => event,
        other => panic!("expected Reordered, got {other:?}"),
    };
    assert_eq!(
        event.body,
        netroll_domain::event::SessionEventBody::RosterArranged {
            order: vec![ids[2], ids[0], ids[1]],
            arranged: false,
        }
    );

    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    let ordered: Vec<_> = state.roster.iter().map(|e| e.check_in_id).collect();
    // Emergency C first, then routine A, B (insertion order preserved).
    assert_eq!(ordered, vec![ids[2], ids[0], ids[1]]);
    assert!(!state.arranged);
}

#[tokio::test]
async fn reorder_roster_is_a_noop_when_already_in_precedence_order() {
    // An already-sorted roster short-circuits with NoOp and no
    // roster.reordered event is appended (avoid log churn).
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "reorder-noop@example.com").await;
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
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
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
        .expect("add");
    let before = log.events_since(row.id, 0).await.expect("log").len();

    let outcome = sessions
        .reorder_roster(row.id, Some(actor), started_at + 2_000)
        .await
        .expect("reorder call");
    assert!(matches!(outcome, ReorderOutcome::NoOp));
    let after = log.events_since(row.id, 0).await.expect("log").len();
    assert_eq!(before, after, "nothing appended for a no-op");
}

async fn folded_state(
    log: &SessionEventLog,
    session_id: uuid::Uuid,
) -> netroll_domain::fold::SessionState {
    let events = log.events_since(session_id, 0).await.expect("read the log");
    netroll_domain::fold::replay(&events, 0)
}

#[tokio::test]
async fn reorder_roster_clears_an_arrangement_even_when_the_order_is_already_precedence() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "reorder-clear@example.com", &["W1AAA", "W1BBB"]).await;
    let at = now_millis();
    log.append(
        session_id,
        &netroll_domain::event::SessionEventBody::RosterArranged {
            order: ids.clone(),
            arranged: true,
        },
        Some(actor),
        at,
    )
    .await
    .expect("append the arrangement");

    let outcome = sessions
        .reorder_roster(session_id, Some(actor), at + 1_000)
        .await
        .expect("reorder");
    let recorded = match outcome {
        ReorderOutcome::Reordered(event) => event,
        other => panic!("expected Reordered, got {other:?}"),
    };
    assert_eq!(
        recorded.body,
        netroll_domain::event::SessionEventBody::RosterArranged {
            order: ids.clone(),
            arranged: false,
        }
    );
    let state = folded_state(&log, session_id).await;
    assert!(!state.arranged);
    assert_eq!(folded_order(&log, session_id).await, ids);
}

#[tokio::test]
async fn arrange_roster_appends_one_arrangement_with_the_given_order() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "arrange@example.com", &["W1AAA", "W1BBB", "W1CCC"]).await;
    let token = folded_state(&log, session_id).await.order_seq;
    let order = vec![ids[2], ids[0], ids[1]];

    let outcome = sessions
        .arrange_roster(session_id, &order, token, Some(actor), now_millis())
        .await
        .expect("arrange");
    let recorded = match outcome {
        ArrangeOutcome::Arranged(event) => event,
        other => panic!("expected Arranged, got {other:?}"),
    };
    assert_eq!(
        recorded.body,
        netroll_domain::event::SessionEventBody::RosterArranged {
            order: order.clone(),
            arranged: true,
        }
    );
    let state = folded_state(&log, session_id).await;
    assert!(state.arranged);
    assert_eq!(state.order_seq, recorded.seq);
    assert_eq!(folded_order(&log, session_id).await, order);
}

#[tokio::test]
async fn arrange_roster_refusals_and_its_no_op_append_nothing() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) = seed_live_roster(
        &pool,
        "arrange-refused@example.com",
        &["W1AAA", "W1BBB", "W1CCC"],
    )
    .await;
    let token = folded_state(&log, session_id).await.order_seq;
    let arranged = vec![ids[1], ids[0], ids[2]];
    assert!(matches!(
        sessions
            .arrange_roster(session_id, &arranged, token, Some(actor), now_millis())
            .await
            .expect("arrange"),
        ArrangeOutcome::Arranged(_)
    ));
    let token = folded_state(&log, session_id).await.order_seq;
    let length = log.events_since(session_id, 0).await.expect("log").len();

    for (order, expected, refusal) in [
        (
            vec![ids[0], ids[0], ids[2]],
            token,
            ArrangeRefusal::Duplicate,
        ),
        (arranged.clone(), token - 1, ArrangeRefusal::StaleOrder),
        (
            vec![ids[0], ids[1]],
            token,
            ArrangeRefusal::NotThePermutation,
        ),
        (
            vec![ids[0], ids[1], ids[2], uuid::Uuid::now_v7()],
            token,
            ArrangeRefusal::NotThePermutation,
        ),
    ] {
        let outcome = sessions
            .arrange_roster(session_id, &order, expected, Some(actor), now_millis())
            .await
            .expect("arrange");
        assert!(
            matches!(outcome, ArrangeOutcome::Refused(r) if r == refusal),
            "{refusal:?}: got {outcome:?}"
        );
        assert_eq!(
            log.events_since(session_id, 0).await.expect("log").len(),
            length,
            "{refusal:?} appended"
        );
    }
    let repeat = sessions
        .arrange_roster(session_id, &arranged, token, Some(actor), now_millis())
        .await
        .expect("arrange");
    assert!(matches!(repeat, ArrangeOutcome::NoOp), "got {repeat:?}");
    assert_eq!(
        log.events_since(session_id, 0).await.expect("log").len(),
        length
    );
    let missing = sessions
        .arrange_roster(uuid::Uuid::now_v7(), &[], 0, Some(actor), now_millis())
        .await
        .expect("arrange");
    assert!(
        matches!(missing, ArrangeOutcome::Missing),
        "got {missing:?}"
    );
}

#[tokio::test]
async fn set_worked_station_appends_and_folds_the_cursor() {
    // Set_worked_station folds the log, validates the target,
    // and appends station.worked-set so the cursor folds onto the state.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "worked-owner@example.com").await;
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
    let id = uuid::Uuid::now_v7();
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &parse_callsign("W1AW").expect("valid"),
            check_in_id: id,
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
        .set_worked_station(row.id, Some(id), None, Some(actor), started_at + 2_000)
        .await
        .expect("worked-station call");
    let event = match outcome {
        WorkedStationOutcome::Set(event) => event,
        other => panic!("expected Set, got {other:?}"),
    };
    assert_eq!(event.body.kind(), "station.worked-set");

    let events = log.events_since(row.id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    assert_eq!(state.working_check_in_id, Some(id));

    // An off-roster target is refused with UnknownCheckIn, no append.
    let before = log.events_since(row.id, 0).await.expect("log").len();
    let refused = sessions
        .set_worked_station(
            row.id,
            Some(uuid::Uuid::now_v7()),
            None,
            Some(actor),
            started_at + 3_000,
        )
        .await
        .expect("worked-station call");
    assert!(matches!(refused, WorkedStationOutcome::UnknownCheckIn));
    let after = log.events_since(row.id, 0).await.expect("log").len();
    assert_eq!(before, after, "no append for an unknown target");

    // Clearing the cursor (None) appends and folds to None.
    let cleared = sessions
        .set_worked_station(row.id, None, None, Some(actor), started_at + 4_000)
        .await
        .expect("worked-station call");
    assert!(matches!(cleared, WorkedStationOutcome::Set(_)));
    let events = log.events_since(row.id, 0).await.expect("read the log");
    assert_eq!(
        netroll_domain::fold::replay(&events, 0).working_check_in_id,
        None
    );
}

async fn view_order(log: &SessionEventLog, session_id: uuid::Uuid) -> Vec<uuid::Uuid> {
    let events = log.events_since(session_id, 0).await.expect("read the log");
    let state = netroll_domain::fold::replay(&events, 0);
    netroll_domain::fold::roster_view(&state)
        .iter()
        .map(|entry| entry.check_in_id)
        .collect()
}

async fn enable_worked_sink(
    sessions: &NetSessionRepo,
    session_id: uuid::Uuid,
    actor: uuid::Uuid,
    at: u64,
) {
    let outcome = sessions
        .set_roster_order_mode(
            session_id,
            netroll_domain::fold::RosterOrderMode::WorkedSink,
            Some(actor),
            at,
        )
        .await
        .expect("mode");
    assert!(matches!(outcome, OrderModeOutcome::Set(_)));
}

#[tokio::test]
async fn set_worked_station_under_worked_sink_appends_only_the_cursor_move() {
    // The station the cursor leaves sinks in the view; the base order is never
    // rewritten, so a new round or a Back finds every station in its slot.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "sink-a@example.com", &["W1AAA", "W1BBB", "W1CCC"]).await;
    let at = now_millis();
    enable_worked_sink(&sessions, session_id, actor, at).await;
    sessions
        .set_worked_station(session_id, Some(ids[0]), None, Some(actor), at + 1_000)
        .await
        .expect("worked-station");
    let before = event_kinds(&log, session_id).await.len();
    let outcome = sessions
        .set_worked_station(session_id, Some(ids[1]), None, Some(actor), at + 2_000)
        .await
        .expect("worked-station");
    assert!(matches!(outcome, WorkedStationOutcome::Set(_)));
    assert_eq!(
        event_kinds(&log, session_id).await[before..].to_vec(),
        vec!["station.worked-set"]
    );
    assert_eq!(
        folded_order(&log, session_id).await,
        vec![ids[0], ids[1], ids[2]]
    );
    assert_eq!(
        view_order(&log, session_id).await,
        vec![ids[1], ids[2], ids[0]]
    );
}

#[tokio::test]
async fn a_re_worked_station_holding_the_cursor_stays_in_the_waiting_view() {
    // Re-working A with the legacy command leaves its `Worked` in place, so
    // only the cursor exemption keeps it out of the collapsed worked block.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) = seed_live_roster(
        &pool,
        "sink-round2@example.com",
        &["W1AAA", "W1BBB", "W1CCC"],
    )
    .await;
    let at = now_millis();
    enable_worked_sink(&sessions, session_id, actor, at).await;
    for (offset, target) in [(1_000, ids[0]), (2_000, ids[1]), (3_000, ids[0])] {
        sessions
            .set_worked_station(session_id, Some(target), None, Some(actor), at + offset)
            .await
            .expect("worked-station");
    }
    let kinds = event_kinds(&log, session_id).await;
    assert!(!kinds.contains(&"roster.reordered"));
    assert!(!kinds.contains(&"roster.arranged"));
    assert_eq!(
        folded_order(&log, session_id).await,
        vec![ids[0], ids[1], ids[2]]
    );
    assert_eq!(
        view_order(&log, session_id).await,
        vec![ids[0], ids[2], ids[1]]
    );
}

#[tokio::test]
async fn set_worked_station_with_worked_sink_off_still_appends_exactly_one_event() {
    // With the mode OFF — every existing and every new session — the shipped
    // behaviour is byte-identical.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "sink-b@example.com", &["W1AAA", "W1BBB", "W1CCC"]).await;
    let at = now_millis();
    sessions
        .set_worked_station(session_id, Some(ids[0]), None, Some(actor), at)
        .await
        .expect("worked-station");
    let before = event_kinds(&log, session_id).await.len();
    let outcome = sessions
        .set_worked_station(session_id, Some(ids[1]), None, Some(actor), at + 1_000)
        .await
        .expect("worked-station");
    assert!(matches!(outcome, WorkedStationOutcome::Set(_)));
    assert_eq!(
        event_kinds(&log, session_id).await[before..].to_vec(),
        vec!["station.worked-set"]
    );
    assert_eq!(
        folded_order(&log, session_id).await,
        vec![ids[0], ids[1], ids[2]],
        "the roster order is untouched by a cursor move with the mode off"
    );
}

#[tokio::test]
async fn add_check_in_under_worked_sink_appends_only_the_check_in() {
    // A late arrival joins the end of the base order; the view lists it above
    // the worked block without any recorded permutation.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "sink-d@example.com", &["W1AAA", "W1BBB", "W1CCC"]).await;
    let at = now_millis();
    enable_worked_sink(&sessions, session_id, actor, at).await;
    for (offset, target) in [(1_000, ids[0]), (2_000, ids[1])] {
        sessions
            .set_worked_station(session_id, Some(target), None, Some(actor), at + offset)
            .await
            .expect("worked-station");
    }
    let before = event_kinds(&log, session_id).await.len();
    let late = uuid::Uuid::now_v7();
    let outcome = sessions
        .add_check_in(NewCheckIn {
            session_id,
            callsign: &parse_callsign("W1DDD").expect("valid"),
            check_in_id: late,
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
            at_millis: at + 3_000,
        })
        .await
        .expect("add");
    assert!(matches!(outcome, AddCheckInOutcome::Added(_)));
    assert_eq!(
        event_kinds(&log, session_id).await[before..].to_vec(),
        vec!["checkin.added"]
    );
    assert_eq!(
        folded_order(&log, session_id).await,
        vec![ids[0], ids[1], ids[2], late]
    );
    assert_eq!(
        view_order(&log, session_id).await,
        vec![ids[1], ids[2], late, ids[0]],
        "the late arrival is listed above the worked block"
    );
}

#[tokio::test]
async fn reorder_roster_under_worked_sink_records_the_plain_precedence_order() {
    // A composed (sunk) order recorded into the base would survive a new round;
    // the view applies worked-sink OUTER over whatever precedence recorded.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) = seed_live_roster(
        &pool,
        "sink-e@example.com",
        &["W1AAA", "W1BBB", "W1CCC", "W1DDD"],
    )
    .await;
    let at = now_millis();
    // A -> emergency, C -> priority; B and D stay routine.
    for (offset, index, call, precedence) in [
        (0, 0, "W1AAA", Precedence::Emergency),
        (500, 2, "W1CCC", Precedence::Priority),
    ] {
        sessions
            .edit_check_in(CheckInEdit {
                session_id,
                check_in_id: ids[index],
                expected_version: 1,
                callsign: &parse_callsign(call).expect("valid"),
                name: None,
                location: None,
                grid: None,
                signal_report: None,
                staying: StayingStatus::InAndOut,
                precedence,
                traffic: None,
                notes: None,
                public_note: None,
                via: None,
                relayed_by: None,
                actor_id: Some(actor),
                at_millis: at + offset,
            })
            .await
            .expect("edit");
    }
    enable_worked_sink(&sessions, session_id, actor, at + 1_000).await;
    for (offset, target) in [(2_000, ids[0]), (3_000, ids[1])] {
        sessions
            .set_worked_station(session_id, Some(target), None, Some(actor), at + offset)
            .await
            .expect("worked-station");
    }

    let outcome = sessions
        .reorder_roster(session_id, Some(actor), at + 4_000)
        .await
        .expect("reorder");
    let recorded = match outcome {
        ReorderOutcome::Reordered(event) => event,
        other => panic!("expected Reordered, got {other:?}"),
    };
    assert_eq!(
        recorded.body,
        netroll_domain::event::SessionEventBody::RosterArranged {
            order: vec![ids[0], ids[2], ids[1], ids[3]],
            arranged: false,
        },
        "the plain precedence order, worked station included at its rank"
    );
    assert_eq!(
        view_order(&log, session_id).await,
        // Waiting group by precedence (C priority, then B and D routine), then
        // the worked group (A, emergency) last.
        vec![ids[2], ids[1], ids[3], ids[0]]
    );

    let repeat = sessions
        .reorder_roster(session_id, Some(actor), at + 5_000)
        .await
        .expect("reorder");
    assert!(
        matches!(repeat, ReorderOutcome::NoOp),
        "the base already equals the precedence order"
    );
}

#[tokio::test]
async fn enabling_worked_sink_appends_only_the_mode_event() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "sink-f@example.com", &["W1AAA", "W1BBB", "W1CCC"]).await;
    let at = now_millis();
    for (offset, target) in [(0, ids[0]), (1_000, ids[1])] {
        sessions
            .set_worked_station(session_id, Some(target), None, Some(actor), at + offset)
            .await
            .expect("worked-station");
    }
    let before = event_kinds(&log, session_id).await.len();
    enable_worked_sink(&sessions, session_id, actor, at + 2_000).await;
    assert_eq!(
        event_kinds(&log, session_id).await[before..].to_vec(),
        vec!["roster.order-mode-set"]
    );
    assert_eq!(
        folded_order(&log, session_id).await,
        vec![ids[0], ids[1], ids[2]]
    );
    assert_eq!(
        view_order(&log, session_id).await,
        vec![ids[1], ids[2], ids[0]]
    );

    // Setting the same mode again is a no-op: nothing appended, no churn.
    let repeat = sessions
        .set_roster_order_mode(
            session_id,
            netroll_domain::fold::RosterOrderMode::WorkedSink,
            Some(actor),
            at + 3_000,
        )
        .await
        .expect("mode");
    assert!(matches!(repeat, OrderModeOutcome::NoOp));
    assert_eq!(event_kinds(&log, session_id).await.len(), before + 1);
}
