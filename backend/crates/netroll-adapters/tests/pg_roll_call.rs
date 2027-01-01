// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The roll-call commands.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::net_sessions::NetSessionRepo;
use netroll_adapters::pg::session_events::SessionEventLog;
use netroll_domain::event::SessionEvent;
use netroll_domain::ports::live::{RollCallOutcome, WorkedStationOutcome};
use netroll_domain::roll_call::{Advance, AdvanceOutcome, Back, RollCallCommand, RollCallRefusal};
use pg_fixtures::{event_kinds, folded_order, migrated_pool, now_millis, seed_live_roster};

async fn roll_state(
    log: &SessionEventLog,
    session_id: uuid::Uuid,
) -> netroll_domain::fold::SessionState {
    netroll_domain::fold::replay(
        &log.events_since(session_id, 0).await.expect("read the log"),
        0,
    )
}

fn roll_advance(
    outcome: AdvanceOutcome,
    from: Option<uuid::Uuid>,
    to: Option<uuid::Uuid>,
) -> RollCallCommand {
    RollCallCommand::Advance(Advance::new(outcome, from, to).expect("a valid shape"))
}

// Applies `command` at the session's current roll seq, expecting it to apply.
async fn roll_apply(
    sessions: &NetSessionRepo,
    log: &SessionEventLog,
    session_id: uuid::Uuid,
    actor: uuid::Uuid,
    command: RollCallCommand,
) -> Vec<SessionEvent> {
    let expected = roll_state(log, session_id).await.roll_seq;
    match sessions
        .roll_call(session_id, &command, expected, Some(actor), now_millis())
        .await
        .expect("roll-call call")
    {
        RollCallOutcome::Applied(events) => events,
        other => panic!("expected Applied for {command:?}, got {other:?}"),
    }
}

#[tokio::test]
async fn roll_call_advance_appends_its_plan_at_consecutive_seqs_and_folds_it() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "roll-a@example.com", &["W1AAA", "W1BBB"]).await;

    let first = roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::Worked, None, Some(ids[0])),
    )
    .await;
    assert_eq!(
        first.iter().map(|e| e.body.kind()).collect::<Vec<_>>(),
        vec!["cursor.moved"]
    );

    let moved = roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::NoAnswer, Some(ids[0]), Some(ids[1])),
    )
    .await;
    assert_eq!(
        moved.iter().map(|e| e.body.kind()).collect::<Vec<_>>(),
        vec!["station.outcome-set", "cursor.moved"]
    );
    assert_eq!(moved[1].seq, moved[0].seq + 1, "one transaction, in order");

    let state = roll_state(&log, session_id).await;
    assert_eq!(state.working_check_in_id, Some(ids[1]));
    assert_eq!(state.roll_seq, moved[1].seq);
    assert_eq!(
        state.roster[0].outcome,
        Some(netroll_domain::fold::StationOutcome::NoAnswer { attempts: 1 })
    );
}

#[tokio::test]
async fn roll_call_back_and_start_round_apply_their_plans() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "roll-b@example.com", &["W1AAA", "W1BBB"]).await;
    roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::Worked, None, Some(ids[0])),
    )
    .await;
    roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::Worked, Some(ids[0]), Some(ids[1])),
    )
    .await;
    let back = roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        RollCallCommand::Back(Back {
            to: ids[0],
            restore: None,
        }),
    )
    .await;
    assert_eq!(back.len(), 2);
    let state = roll_state(&log, session_id).await;
    assert_eq!(state.working_check_in_id, Some(ids[0]));
    assert_eq!(state.roster[0].outcome, None);

    roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::Worked, Some(ids[0]), None),
    )
    .await;
    let started = roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        RollCallCommand::StartRound,
    )
    .await;
    assert_eq!(
        started.iter().map(|e| e.body.kind()).collect::<Vec<_>>(),
        vec!["round.started"]
    );
    assert_eq!(roll_state(&log, session_id).await.current_round(), 2);
}

// Releases `a` and `b` together at the session's current roll seq and asserts
// exactly one applied, the other was refused stale, and the log grew by the
// winner's events alone.
async fn roll_call_race(
    sessions: &NetSessionRepo,
    log: &SessionEventLog,
    session_id: uuid::Uuid,
    actor: uuid::Uuid,
    [a, b]: [RollCallCommand; 2],
) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let expected = roll_state(log, session_id).await.roll_seq;
    let before = log.events_since(session_id, 0).await.expect("log").len();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let arrived = Arc::new(AtomicUsize::new(0));
    let race = |command: RollCallCommand| {
        let sessions = sessions.clone();
        let barrier = Arc::clone(&barrier);
        let arrived = Arc::clone(&arrived);
        async move {
            arrived.fetch_add(1, Ordering::SeqCst);
            barrier.wait().await;
            sessions
                .roll_call(session_id, &command, expected, Some(actor), now_millis())
                .await
                .expect("roll-call call")
        }
    };
    let (first, second) = tokio::join!(tokio::spawn(race(a)), tokio::spawn(race(b)));
    assert_eq!(
        arrived.load(Ordering::SeqCst),
        2,
        "both reached the barrier"
    );
    let outcomes = [first.expect("task a"), second.expect("task b")];
    let applied: Vec<usize> = outcomes
        .iter()
        .filter_map(|o| match o {
            RollCallOutcome::Applied(events) => Some(events.len()),
            _ => None,
        })
        .collect();
    let stale = outcomes
        .iter()
        .filter(|o| matches!(o, RollCallOutcome::Refused(RollCallRefusal::StaleCursor)))
        .count();
    assert_eq!(applied.len(), 1, "{outcomes:?}");
    assert_eq!(stale, 1, "{outcomes:?}");
    let after = log.events_since(session_id, 0).await.expect("log").len();
    assert_eq!(after, before + applied[0], "only the winner's events");
}

#[tokio::test]
async fn roll_call_racing_commands_on_one_roll_seq_apply_exactly_once() {
    let (_database, pool) = migrated_pool().await;
    for attempt in 0..10 {
        let (sessions, log, session_id, actor, ids) = seed_live_roster(
            &pool,
            &format!("roll-race-{attempt}@example.com"),
            &["W1AAA", "W1BBB", "W1CCC"],
        )
        .await;
        roll_apply(
            &sessions,
            &log,
            session_id,
            actor,
            roll_advance(AdvanceOutcome::Worked, None, Some(ids[0])),
        )
        .await;
        // Two Advances off the same station. The loser also fails the `from`
        // check, so this race alone cannot prove the token.
        roll_call_race(
            &sessions,
            &log,
            session_id,
            actor,
            [
                roll_advance(AdvanceOutcome::Worked, Some(ids[0]), Some(ids[1])),
                roll_advance(AdvanceOutcome::Worked, Some(ids[0]), Some(ids[2])),
            ],
        )
        .await;
        let cursor = roll_state(&log, session_id).await.working_check_in_id;
        roll_apply(
            &sessions,
            &log,
            session_id,
            actor,
            roll_advance(AdvanceOutcome::Worked, cursor, None),
        )
        .await;
        // Two Start rounds: each would apply alone, so only the token refuses
        // the second.
        roll_call_race(
            &sessions,
            &log,
            session_id,
            actor,
            [RollCallCommand::StartRound, RollCallCommand::StartRound],
        )
        .await;
        assert_eq!(roll_state(&log, session_id).await.current_round(), 2);
    }
}

#[tokio::test]
async fn roll_call_back_across_a_round_start_is_stale_and_appends_nothing() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "roll-round@example.com", &["W1AAA", "W1BBB"]).await;
    roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::Worked, None, Some(ids[0])),
    )
    .await;
    roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::Worked, Some(ids[0]), None),
    )
    .await;
    let before_start = roll_state(&log, session_id).await.roll_seq;
    roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        RollCallCommand::StartRound,
    )
    .await;
    let before = log.events_since(session_id, 0).await.expect("log").len();

    let outcome = sessions
        .roll_call(
            session_id,
            &RollCallCommand::Back(Back {
                to: ids[0],
                restore: None,
            }),
            before_start,
            Some(actor),
            now_millis(),
        )
        .await
        .expect("roll-call call");
    assert!(
        matches!(
            outcome,
            RollCallOutcome::Refused(RollCallRefusal::StaleCursor)
        ),
        "{outcome:?}"
    );
    assert_eq!(
        log.events_since(session_id, 0).await.expect("log").len(),
        before
    );
}

#[tokio::test]
async fn roll_call_every_refusal_leaves_the_log_unchanged() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) = seed_live_roster(
        &pool,
        "roll-refuse@example.com",
        &["W1AAA", "W1BBB", "W1CCC"],
    )
    .await;
    roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::Worked, None, Some(ids[0])),
    )
    .await;
    // Remove C, so a station-gone refusal has a real removed station to name.
    let c_version = roll_state(&log, session_id)
        .await
        .roster
        .iter()
        .find(|e| e.check_in_id == ids[2])
        .expect("C on the roster")
        .version;
    sessions
        .remove_check_in(session_id, ids[2], c_version, Some(actor), now_millis())
        .await
        .expect("remove C");
    let roll_seq = roll_state(&log, session_id).await.roll_seq;

    for (command, expected, refusal) in [
        (
            roll_advance(AdvanceOutcome::Worked, Some(ids[0]), Some(ids[1])),
            roll_seq - 1,
            RollCallRefusal::StaleCursor,
        ),
        (
            roll_advance(AdvanceOutcome::Worked, Some(ids[0]), Some(ids[2])),
            roll_seq,
            RollCallRefusal::StationGone,
        ),
        (
            RollCallCommand::Back(Back {
                to: ids[2],
                restore: None,
            }),
            roll_seq,
            RollCallRefusal::StationGone,
        ),
        (
            roll_advance(AdvanceOutcome::Worked, Some(ids[1]), Some(ids[0])),
            roll_seq,
            RollCallRefusal::StaleCursor,
        ),
        (
            RollCallCommand::StartRound,
            roll_seq,
            RollCallRefusal::CursorSet,
        ),
    ] {
        let before = log.events_since(session_id, 0).await.expect("log").len();
        let outcome = sessions
            .roll_call(session_id, &command, expected, Some(actor), now_millis())
            .await
            .expect("roll-call call");
        match outcome {
            RollCallOutcome::Refused(got) => assert_eq!(got, refusal, "{command:?}"),
            other => panic!("expected {refusal:?} for {command:?}, got {other:?}"),
        }
        assert_eq!(
            log.events_since(session_id, 0).await.expect("log").len(),
            before,
            "{command:?} appended nothing"
        );
    }
}

#[tokio::test]
async fn roll_call_on_a_missing_or_closed_session_appends_nothing() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "roll-closed@example.com", &["W1AAA"]).await;
    let command = roll_advance(AdvanceOutcome::Worked, None, Some(ids[0]));
    let missing = sessions
        .roll_call(uuid::Uuid::now_v7(), &command, 0, Some(actor), now_millis())
        .await
        .expect("roll-call call");
    assert!(matches!(missing, RollCallOutcome::Missing), "{missing:?}");

    sessions
        .close(session_id, now_millis(), Some(actor))
        .await
        .expect("close");
    let before = log.events_since(session_id, 0).await.expect("log").len();
    let closed = sessions
        .roll_call(session_id, &command, 0, Some(actor), now_millis())
        .await
        .expect("roll-call call");
    assert!(matches!(closed, RollCallOutcome::NotLive), "{closed:?}");
    assert_eq!(
        log.events_since(session_id, 0).await.expect("log").len(),
        before
    );
}

#[tokio::test]
async fn roll_call_advance_under_worked_sink_records_no_reorder() {
    // The station sinks only in the view; a recorded permutation would corrupt
    // the base order.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "roll-sink@example.com", &["W1AAA", "W1BBB", "W1CCC"]).await;
    sessions
        .set_roster_order_mode(
            session_id,
            netroll_domain::fold::RosterOrderMode::WorkedSink,
            Some(actor),
            now_millis(),
        )
        .await
        .expect("mode");
    roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::Worked, None, Some(ids[0])),
    )
    .await;
    let before = event_kinds(&log, session_id).await.len();
    let applied = roll_apply(
        &sessions,
        &log,
        session_id,
        actor,
        roll_advance(AdvanceOutcome::Worked, Some(ids[0]), Some(ids[1])),
    )
    .await;
    let kinds = event_kinds(&log, session_id).await;
    assert_eq!(
        kinds[before..].to_vec(),
        applied.iter().map(|e| e.body.kind()).collect::<Vec<_>>()
    );
    assert!(!kinds[before..].contains(&"roster.reordered"));
    assert!(!kinds[before..].contains(&"roster.arranged"));
    assert_eq!(folded_order(&log, session_id).await, ids);
}

#[tokio::test]
async fn roll_call_worked_station_with_a_stale_roll_seq_is_refused_before_its_other_checks() {
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, session_id, actor, ids) =
        seed_live_roster(&pool, "roll-worked@example.com", &["W1AAA", "W1BBB"]).await;
    sessions
        .set_worked_station(session_id, Some(ids[0]), None, Some(actor), now_millis())
        .await
        .expect("worked-station");
    let roll_seq = roll_state(&log, session_id).await.roll_seq;
    let before = log.events_since(session_id, 0).await.expect("log").len();

    // Stale even when the target is already the cursor (the no-op case) and
    // when it is off the roster: the operator is told the net moved on.
    for target in [Some(ids[0]), Some(uuid::Uuid::now_v7()), Some(ids[1])] {
        let outcome = sessions
            .set_worked_station(
                session_id,
                target,
                Some(roll_seq - 1),
                Some(actor),
                now_millis(),
            )
            .await
            .expect("worked-station");
        assert!(
            matches!(outcome, WorkedStationOutcome::StaleCursor),
            "{target:?}: {outcome:?}"
        );
    }
    assert_eq!(
        log.events_since(session_id, 0).await.expect("log").len(),
        before
    );

    let matching = sessions
        .set_worked_station(
            session_id,
            Some(ids[1]),
            Some(roll_seq),
            Some(actor),
            now_millis(),
        )
        .await
        .expect("worked-station");
    assert!(
        matches!(matching, WorkedStationOutcome::Set(_)),
        "{matching:?}"
    );
}
