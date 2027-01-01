// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The roll-call commands (Advance, Back, Start round) as pure planners: given
//! the state replayed under the session lock, each returns the events to append
//! or a typed refusal. Legality lives here, never in [`crate::fold`].

use thiserror::Error;
use uuid::Uuid;

use crate::event::SessionEventBody;
use crate::fold::{SessionState, StationOutcome};

/// What an Advance records for the station it leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvanceOutcome {
    /// Net control worked the station.
    Worked,
    /// The station did not answer; the planner counts the attempt.
    NoAnswer,
}

/// An Advance whose shape is valid: it leaves a station, moves to one, or
/// both, and never names the same station twice. Built only through
/// [`Advance::new`], so a planner never sees a shape refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Advance {
    outcome: AdvanceOutcome,
    from: Option<Uuid>,
    to: Option<Uuid>,
}

/// Why an Advance request has no valid shape; a 400 at the HTTP boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum AdvanceShapeError {
    /// Neither `from` nor `to`: there is nothing to do.
    #[error("an advance names a station to leave, one to move to, or both")]
    NothingToDo,
    /// `from` and `to` are the same station.
    #[error("an advance cannot move to the station it leaves")]
    SameStation,
}

impl Advance {
    /// Validates an Advance's shape. `from` is the station the caller believes
    /// is being worked (`None` when no cursor is set); `to` is the next one
    /// (`None` ends the round's calling).
    pub fn new(
        outcome: AdvanceOutcome,
        from: Option<Uuid>,
        to: Option<Uuid>,
    ) -> Result<Self, AdvanceShapeError> {
        match (from, to) {
            (None, None) => Err(AdvanceShapeError::NothingToDo),
            (Some(a), Some(b)) if a == b => Err(AdvanceShapeError::SameStation),
            _ => Ok(Self { outcome, from, to }),
        }
    }
}

/// A Back: the station to return the cursor to, and the outcome it had before
/// the Advance being undone (the console's undo stack holds it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Back {
    /// The station the cursor returns to.
    pub to: Uuid,
    /// The outcome restored onto `to`, absolute.
    pub restore: Option<StationOutcome>,
}

/// One roll-call command, as the repository's single entry point takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollCallCommand {
    /// Mark the station being left and move the cursor on.
    Advance(Advance),
    /// Put the cursor and an outcome back where they were.
    Back(Back),
    /// Start the next round.
    StartRound,
}

/// A roll-call command refused against the replayed state. Every refusal
/// appends nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RollCallRefusal {
    /// The caller's expected roll seq is not the session's, or its `from` is
    /// not the cursor: someone else moved the roll call on.
    #[error("the roll call moved on since the caller last saw it")]
    StaleCursor,
    /// A named station is not on the roster (removed, or never there).
    #[error("the station is no longer on the roster")]
    StationGone,
    /// Start round while a station is still being worked.
    #[error("a station is still being worked")]
    CursorSet,
    /// The round counter is at its maximum; no next round can be numbered.
    #[error("no further round can be numbered")]
    RoundLimit,
}

/// Plans `command` against `state`, the fold replayed under the session lock.
/// Returns the bodies to append, in order, or the refusal. None of them is a
/// `roster.reordered`: a recorded sink would corrupt the base order.
pub fn plan(
    state: &SessionState,
    expected_roll_seq: u64,
    command: &RollCallCommand,
) -> Result<Vec<SessionEventBody>, RollCallRefusal> {
    if expected_roll_seq != state.roll_seq {
        return Err(RollCallRefusal::StaleCursor);
    }
    match command {
        RollCallCommand::Advance(advance) => plan_advance(state, advance),
        RollCallCommand::Back(back) => plan_back(state, back),
        RollCallCommand::StartRound => plan_start_round(state),
    }
}

fn plan_advance(
    state: &SessionState,
    advance: &Advance,
) -> Result<Vec<SessionEventBody>, RollCallRefusal> {
    for named in [advance.from, advance.to].into_iter().flatten() {
        ensure_on_roster(state, named)?;
    }
    // A removal clears the cursor without moving the roll seq, so the token
    // alone cannot tell the caller's `from` is no longer being worked.
    if advance.from != state.working_check_in_id {
        return Err(RollCallRefusal::StaleCursor);
    }
    let mut bodies = Vec::with_capacity(2);
    if let Some(from) = advance.from {
        bodies.push(SessionEventBody::StationOutcomeSet {
            check_in_id: from,
            outcome: Some(mint(advance.outcome, current_outcome(state, from))),
        });
    }
    bodies.push(SessionEventBody::CursorMoved {
        check_in_id: advance.to,
    });
    Ok(bodies)
}

fn plan_back(state: &SessionState, back: &Back) -> Result<Vec<SessionEventBody>, RollCallRefusal> {
    ensure_on_roster(state, back.to)?;
    Ok(vec![
        SessionEventBody::StationOutcomeSet {
            check_in_id: back.to,
            outcome: back.restore,
        },
        SessionEventBody::CursorMoved {
            check_in_id: Some(back.to),
        },
    ])
}

fn plan_start_round(state: &SessionState) -> Result<Vec<SessionEventBody>, RollCallRefusal> {
    if state.working_check_in_id.is_some() {
        return Err(RollCallRefusal::CursorSet);
    }
    let round = state
        .current_round()
        .checked_add(1)
        .ok_or(RollCallRefusal::RoundLimit)?;
    Ok(vec![SessionEventBody::RoundStarted { round }])
}

fn ensure_on_roster(state: &SessionState, check_in_id: Uuid) -> Result<(), RollCallRefusal> {
    if state.roster.iter().any(|e| e.check_in_id == check_in_id) {
        Ok(())
    } else {
        Err(RollCallRefusal::StationGone)
    }
}

fn current_outcome(state: &SessionState, check_in_id: Uuid) -> Option<StationOutcome> {
    state
        .roster
        .iter()
        .find(|e| e.check_in_id == check_in_id)
        .and_then(|e| e.outcome)
}

// The only place a no-answer's `attempts` is created, so it is never 0, which
// the stored codec refuses. Saturating because debug builds panic on `u8`
// overflow, and only "is it 1" is ever read downstream.
fn mint(outcome: AdvanceOutcome, previous: Option<StationOutcome>) -> StationOutcome {
    match (outcome, previous) {
        (AdvanceOutcome::Worked, _) => StationOutcome::Worked,
        (AdvanceOutcome::NoAnswer, Some(StationOutcome::NoAnswer { attempts })) => {
            StationOutcome::NoAnswer {
                attempts: attempts.saturating_add(1),
            }
        }
        (AdvanceOutcome::NoAnswer, _) => StationOutcome::NoAnswer { attempts: 1 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check_in::{CheckInSource, StayingStatus};
    use crate::event::SessionEvent;
    use crate::fold::{fold, replay};

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn event(seq: u64, body: SessionEventBody) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: None,
            at: seq * 1_000,
            body,
        }
    }

    fn checkin_body(n: u128) -> SessionEventBody {
        SessionEventBody::CheckinAdded {
            check_in_id: id(n),
            callsign: crate::callsign::parse_callsign("W1AW").expect("valid"),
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
        }
    }

    fn outcome_body(n: u128, outcome: Option<StationOutcome>) -> SessionEventBody {
        SessionEventBody::StationOutcomeSet {
            check_in_id: id(n),
            outcome,
        }
    }

    fn cursor_body(n: Option<u128>) -> SessionEventBody {
        SessionEventBody::CursorMoved {
            check_in_id: n.map(id),
        }
    }

    // Folds `bodies` on top of `state` at the next seqs, as the repository
    // appends a plan.
    fn apply(state: SessionState, bodies: &[SessionEventBody]) -> SessionState {
        bodies.iter().fold(state, |s, body| {
            let seq = s.last_seq + 1;
            fold(s, &event(seq, body.clone()))
        })
    }

    // Stations 1, 2 and 3 on the roster; 2 a no-answer at `attempts`, and the
    // cursor on station 1 at seq 6, so the roll seq is 6.
    fn working_one(attempts: u8) -> SessionState {
        let log: Vec<SessionEvent> = [
            SessionEventBody::SessionStarted {
                ncs_callsign: None,
                definition_id: id(900),
                definition_version: 1,
            },
            checkin_body(1),
            checkin_body(2),
            checkin_body(3),
            outcome_body(2, Some(StationOutcome::NoAnswer { attempts })),
            cursor_body(Some(1)),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, body)| event(i as u64 + 1, body))
        .collect();
        replay(&log, 0)
    }

    fn advance(outcome: AdvanceOutcome, from: Option<u128>, to: Option<u128>) -> RollCallCommand {
        RollCallCommand::Advance(Advance::new(outcome, from.map(id), to.map(id)).expect("valid"))
    }

    #[test]
    fn an_advance_with_nothing_to_do_or_the_same_station_twice_has_no_shape() {
        assert_eq!(
            Advance::new(AdvanceOutcome::Worked, None, None),
            Err(AdvanceShapeError::NothingToDo)
        );
        assert_eq!(
            Advance::new(AdvanceOutcome::Worked, Some(id(1)), Some(id(1))),
            Err(AdvanceShapeError::SameStation)
        );
        assert!(Advance::new(AdvanceOutcome::NoAnswer, Some(id(1)), None).is_ok());
        assert!(Advance::new(AdvanceOutcome::NoAnswer, None, Some(id(1))).is_ok());
    }

    #[test]
    fn an_advance_marks_the_station_it_leaves_then_moves_the_cursor() {
        let state = working_one(1);
        let bodies = plan(
            &state,
            6,
            &advance(AdvanceOutcome::Worked, Some(1), Some(2)),
        );
        assert_eq!(
            bodies,
            Ok(vec![
                outcome_body(1, Some(StationOutcome::Worked)),
                cursor_body(Some(2)),
            ])
        );
    }

    #[test]
    fn an_advance_with_no_to_marks_the_last_station_and_clears_the_cursor() {
        let bodies = plan(
            &working_one(1),
            6,
            &advance(AdvanceOutcome::NoAnswer, Some(1), None),
        );
        assert_eq!(
            bodies,
            Ok(vec![
                outcome_body(1, Some(StationOutcome::NoAnswer { attempts: 1 })),
                cursor_body(None),
            ])
        );
    }

    #[test]
    fn an_advance_with_no_from_only_moves_the_cursor() {
        let state = apply(working_one(1), &[cursor_body(None)]);
        assert_eq!(state.roll_seq, 7);
        let bodies = plan(&state, 7, &advance(AdvanceOutcome::Worked, None, Some(3)));
        assert_eq!(bodies, Ok(vec![cursor_body(Some(3))]));
    }

    #[test]
    fn a_first_no_answer_mints_one_and_a_repeat_mints_one_more() {
        let state = apply(working_one(1), &[cursor_body(Some(2))]);
        let bodies = plan(&state, 7, &advance(AdvanceOutcome::NoAnswer, Some(2), None));
        assert_eq!(
            bodies.map(|b| b[0].clone()),
            Ok(outcome_body(
                2,
                Some(StationOutcome::NoAnswer { attempts: 2 })
            ))
        );
        let first = plan(
            &working_one(1),
            6,
            &advance(AdvanceOutcome::NoAnswer, Some(1), Some(2)),
        );
        assert_eq!(
            first.map(|b| b[0].clone()),
            Ok(outcome_body(
                1,
                Some(StationOutcome::NoAnswer { attempts: 1 })
            ))
        );
    }

    #[test]
    fn a_no_answer_at_the_top_of_the_range_saturates() {
        let state = apply(working_one(255), &[cursor_body(Some(2))]);
        let bodies = plan(&state, 7, &advance(AdvanceOutcome::NoAnswer, Some(2), None));
        assert_eq!(
            bodies.map(|b| b[0].clone()),
            Ok(outcome_body(
                2,
                Some(StationOutcome::NoAnswer { attempts: 255 })
            ))
        );
    }

    #[test]
    fn worked_over_a_no_answer_carries_no_attempts() {
        let state = apply(working_one(3), &[cursor_body(Some(2))]);
        let bodies = plan(
            &state,
            7,
            &advance(AdvanceOutcome::Worked, Some(2), Some(3)),
        );
        assert_eq!(
            bodies.map(|b| b[0].clone()),
            Ok(outcome_body(2, Some(StationOutcome::Worked)))
        );
    }

    #[test]
    fn every_command_refuses_a_stale_roll_seq() {
        let state = working_one(1);
        for command in [
            advance(AdvanceOutcome::Worked, Some(1), Some(2)),
            RollCallCommand::Back(Back {
                to: id(1),
                restore: None,
            }),
            RollCallCommand::StartRound,
        ] {
            assert_eq!(
                plan(&state, 5, &command),
                Err(RollCallRefusal::StaleCursor),
                "{command:?}"
            );
        }
    }

    #[test]
    fn the_stale_check_runs_before_the_roster_check() {
        let state = working_one(1);
        assert_eq!(
            plan(
                &state,
                5,
                &advance(AdvanceOutcome::Worked, Some(1), Some(99))
            ),
            Err(RollCallRefusal::StaleCursor)
        );
    }

    #[test]
    fn an_advance_naming_an_off_roster_station_is_refused_as_gone() {
        let state = working_one(1);
        assert_eq!(
            plan(
                &state,
                6,
                &advance(AdvanceOutcome::Worked, Some(1), Some(99))
            ),
            Err(RollCallRefusal::StationGone)
        );
        assert_eq!(
            plan(
                &state,
                6,
                &advance(AdvanceOutcome::Worked, Some(99), Some(2))
            ),
            Err(RollCallRefusal::StationGone)
        );
    }

    #[test]
    fn an_advance_whose_from_was_removed_is_refused_as_gone() {
        // The removal cleared the cursor without moving the roll seq, so the
        // token alone cannot see it.
        let state = apply(
            working_one(1),
            &[SessionEventBody::CheckinRemoved { check_in_id: id(1) }],
        );
        assert_eq!(state.roll_seq, 6);
        assert_eq!(
            plan(
                &state,
                6,
                &advance(AdvanceOutcome::Worked, Some(1), Some(2))
            ),
            Err(RollCallRefusal::StationGone)
        );
    }

    #[test]
    fn an_advance_whose_from_is_not_the_cursor_is_stale() {
        let state = working_one(1);
        assert_eq!(
            plan(
                &state,
                6,
                &advance(AdvanceOutcome::Worked, Some(2), Some(3))
            ),
            Err(RollCallRefusal::StaleCursor)
        );
        assert_eq!(
            plan(&state, 6, &advance(AdvanceOutcome::Worked, None, Some(3))),
            Err(RollCallRefusal::StaleCursor)
        );
    }

    #[test]
    fn an_advance_naming_a_from_while_no_station_is_being_worked_is_stale() {
        // The inverse of "from absent while the cursor is set": the caller's
        // view still shows a working station the server has already cleared.
        let state = apply(working_one(1), &[cursor_body(None)]);
        assert_eq!(state.working_check_in_id, None);
        assert_eq!(
            plan(
                &state,
                7,
                &advance(AdvanceOutcome::Worked, Some(1), Some(2))
            ),
            Err(RollCallRefusal::StaleCursor)
        );
    }

    #[test]
    fn a_back_restores_the_outcome_then_moves_the_cursor_back() {
        let state = apply(working_one(1), &[cursor_body(Some(2))]);
        let restore = Some(StationOutcome::NoAnswer { attempts: 4 });
        assert_eq!(
            plan(
                &state,
                7,
                &RollCallCommand::Back(Back { to: id(1), restore })
            ),
            Ok(vec![outcome_body(1, restore), cursor_body(Some(1))])
        );
    }

    #[test]
    fn a_back_to_a_removed_station_is_refused_as_gone() {
        let state = apply(
            working_one(1),
            &[
                cursor_body(Some(2)),
                SessionEventBody::CheckinRemoved { check_in_id: id(1) },
            ],
        );
        assert_eq!(
            plan(
                &state,
                7,
                &RollCallCommand::Back(Back {
                    to: id(1),
                    restore: None
                })
            ),
            Err(RollCallRefusal::StationGone)
        );
    }

    #[test]
    fn start_round_numbers_the_next_round() {
        let state = apply(working_one(1), &[cursor_body(None)]);
        assert_eq!(
            plan(&state, 7, &RollCallCommand::StartRound),
            Ok(vec![SessionEventBody::RoundStarted { round: 2 }])
        );
        let in_round_two = apply(state, &[SessionEventBody::RoundStarted { round: 2 }]);
        assert_eq!(
            plan(&in_round_two, 8, &RollCallCommand::StartRound),
            Ok(vec![SessionEventBody::RoundStarted { round: 3 }])
        );
    }

    #[test]
    fn start_round_while_a_station_is_being_worked_is_refused() {
        assert_eq!(
            plan(&working_one(1), 6, &RollCallCommand::StartRound),
            Err(RollCallRefusal::CursorSet)
        );
    }

    #[test]
    fn start_round_past_the_last_numberable_round_is_refused_not_a_panic() {
        let state = SessionState {
            rounds_started: u32::MAX - 1,
            ..apply(working_one(1), &[cursor_body(None)])
        };
        assert_eq!(state.current_round(), u32::MAX);
        assert_eq!(
            plan(&state, 7, &RollCallCommand::StartRound),
            Err(RollCallRefusal::RoundLimit)
        );
    }

    #[test]
    fn no_plan_ever_records_a_reorder() {
        let state = working_one(1);
        let bodies = plan(
            &state,
            6,
            &advance(AdvanceOutcome::Worked, Some(1), Some(2)),
        )
        .expect("applies");
        assert!(!bodies.is_empty());
        assert!(!bodies.iter().any(|b| matches!(
            b,
            SessionEventBody::RosterReordered { .. } | SessionEventBody::RosterArranged { .. }
        )));
    }

    mod back_undoes_advance {
        use super::*;
        use proptest::prelude::*;

        fn arb_outcome() -> impl Strategy<Value = Option<StationOutcome>> {
            prop_oneof![
                Just(None),
                Just(Some(StationOutcome::Worked)),
                (1u8..=255).prop_map(|attempts| Some(StationOutcome::NoAnswer { attempts })),
            ]
        }

        // A folded state with the cursor set, built through the fold so it is
        // one the server could hold: a roster of 2 to 5, any outcome on each,
        // optionally a round already started, then the cursor on one entry.
        fn arb_working_state() -> impl Strategy<Value = (SessionState, usize)> {
            (2usize..=5)
                .prop_flat_map(|n| {
                    (
                        prop::collection::vec(arb_outcome(), n),
                        prop::collection::vec(arb_outcome(), n),
                        any::<bool>(),
                        0..n,
                    )
                })
                .prop_map(|(earlier, current, had_round, cursor)| {
                    let mut bodies = vec![SessionEventBody::SessionStarted {
                        ncs_callsign: None,
                        definition_id: id(900),
                        definition_version: 1,
                    }];
                    let count = current.len();
                    bodies.extend((1..=count as u128).map(checkin_body));
                    if had_round {
                        for (i, outcome) in earlier.iter().enumerate() {
                            bodies.push(outcome_body(i as u128 + 1, *outcome));
                        }
                        bodies.push(SessionEventBody::RoundStarted { round: 2 });
                    }
                    for (i, outcome) in current.iter().enumerate() {
                        bodies.push(outcome_body(i as u128 + 1, *outcome));
                    }
                    bodies.push(cursor_body(Some(cursor as u128 + 1)));
                    (apply(SessionState::default(), &bodies), cursor)
                })
        }

        // A from-less Advance overwrote no outcome, so the undo stack holds
        // nothing for it and no Back can express "cursor back to none": the
        // domain here is Advances whose `from` is the cursor.
        proptest! {
            #[test]
            fn back_of_advance_folds_to_the_starting_state(
                (start, cursor) in arb_working_state(),
                no_answer in any::<bool>(),
                to_pick in any::<Option<prop::sample::Index>>(),
            ) {
                let from = start.roster[cursor].check_in_id;
                let others: Vec<Uuid> = start
                    .roster
                    .iter()
                    .map(|e| e.check_in_id)
                    .filter(|other| *other != from)
                    .collect();
                let to = to_pick.map(|pick| others[pick.index(others.len())]);
                let outcome = if no_answer {
                    AdvanceOutcome::NoAnswer
                } else {
                    AdvanceOutcome::Worked
                };
                let restore = start.roster[cursor].outcome;

                let advance = Advance::new(outcome, Some(from), to).expect("valid");
                let advanced_bodies =
                    plan(&start, start.roll_seq, &RollCallCommand::Advance(advance))
                        .expect("a fresh advance from the cursor applies");
                let advanced = apply(start.clone(), &advanced_bodies);
                let back_bodies = plan(
                    &advanced,
                    advanced.roll_seq,
                    &RollCallCommand::Back(Back { to: from, restore }),
                )
                .expect("a fresh back applies");
                let back = apply(advanced, &back_bodies);

                prop_assert_eq!(
                    SessionState {
                        roll_seq: start.roll_seq,
                        last_seq: start.last_seq,
                        ..back
                    },
                    start
                );
            }
        }
    }
}
