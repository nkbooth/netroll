// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Who net control calls next: one pure rule over a folded session, which the
//! server delivers to the console and the participant page so neither computes
//! it for itself.

use uuid::Uuid;

use crate::check_in::Precedence;
use crate::fold::{RosterEntry, SessionLifecycle, SessionState, StationOutcome};

/// The answer to "who is next" for a folded session.
///
/// One enum rather than a station plus a flag, so "a station and the round is
/// complete" cannot be represented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextStation {
    /// Net control calls this check-in next.
    Station(Uuid),
    /// Everyone has been called this round and nobody is being worked.
    RoundComplete,
    /// No answer: the session is not live, the roster is empty, or the cursor
    /// holds the only station left to call.
    Nothing,
}

impl NextStation {
    /// The check-in to call next, if there is one.
    pub fn check_in_id(self) -> Option<Uuid> {
        match self {
            NextStation::Station(id) => Some(id),
            NextStation::RoundComplete | NextStation::Nothing => None,
        }
    }

    /// Whether the round is complete.
    pub fn round_complete(self) -> bool {
        self == NextStation::RoundComplete
    }
}

/// The next station for a folded session.
///
/// Candidates are entries with no outcome this round, excluding the cursor.
/// Emergency candidates come first; then, when net control arranged the
/// roster, the first candidate in base order, otherwise Priority before
/// Routine, each in base order. Only when no candidate is left is a station
/// with one no-answer re-offered, in base order whatever its precedence,
/// still excluding the cursor. The round is complete when the roster is
/// non-empty, nobody is being worked and nothing is left.
///
/// [`NextStation::Nothing`] unless the session is live: close clears the
/// cursor, so without this gate a closed session would answer with a station
/// that was never called. The order mode is not read, because worked-sink
/// changes only how the roster is shown, never the call order.
pub fn next_station(state: &SessionState) -> NextStation {
    if state.lifecycle != SessionLifecycle::Live {
        return NextStation::Nothing;
    }
    let cursor = state.working_check_in_id;
    let callable: Vec<&RosterEntry> = state
        .roster
        .iter()
        .filter(|entry| Some(entry.check_in_id) != cursor)
        .collect();
    let candidates: Vec<&RosterEntry> = callable
        .iter()
        .copied()
        .filter(|entry| entry.outcome.is_none())
        .collect();
    let re_offered = || {
        callable
            .iter()
            .copied()
            .find(|entry| entry.outcome == Some(StationOutcome::NoAnswer { attempts: 1 }))
    };
    match first_candidate(&candidates, state.arranged).or_else(re_offered) {
        Some(entry) => NextStation::Station(entry.check_in_id),
        None if !state.roster.is_empty() && cursor.is_none() => NextStation::RoundComplete,
        None => NextStation::Nothing,
    }
}

fn first_candidate<'a>(candidates: &[&'a RosterEntry], arranged: bool) -> Option<&'a RosterEntry> {
    let first_with = |precedence: Precedence| {
        candidates
            .iter()
            .copied()
            .find(|entry| entry.precedence == precedence)
    };
    let after_emergency = || {
        if arranged {
            candidates.first().copied()
        } else {
            first_with(Precedence::Priority).or_else(|| candidates.first().copied())
        }
    };
    first_with(Precedence::Emergency).or_else(after_emergency)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check_in::{CheckInSource, StayingStatus};
    use crate::event::{SessionEvent, SessionEventBody};
    use crate::fold::fold;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn started() -> SessionEventBody {
        SessionEventBody::SessionStarted {
            ncs_callsign: None,
            definition_id: id(900),
            definition_version: 1,
        }
    }

    fn checkin(n: u128) -> SessionEventBody {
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

    fn precedence(n: u128, precedence: Precedence) -> SessionEventBody {
        SessionEventBody::CheckinUpdated {
            check_in_id: id(n),
            callsign: crate::callsign::parse_callsign("W1AW").expect("valid"),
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
        }
    }

    fn outcome(n: u128, outcome: Option<StationOutcome>) -> SessionEventBody {
        SessionEventBody::StationOutcomeSet {
            check_in_id: id(n),
            outcome,
        }
    }

    fn worked(n: u128) -> SessionEventBody {
        outcome(n, Some(StationOutcome::Worked))
    }

    fn no_answer(n: u128, attempts: u8) -> SessionEventBody {
        outcome(n, Some(StationOutcome::NoAnswer { attempts }))
    }

    fn cursor(n: Option<u128>) -> SessionEventBody {
        SessionEventBody::CursorMoved {
            check_in_id: n.map(id),
        }
    }

    fn worked_set(n: Option<u128>) -> SessionEventBody {
        SessionEventBody::StationWorkedSet {
            check_in_id: n.map(id),
        }
    }

    fn arranged(order: &[u128], by_ncs: bool) -> SessionEventBody {
        SessionEventBody::RosterArranged {
            order: order.iter().copied().map(id).collect(),
            arranged: by_ncs,
        }
    }

    fn apply(state: SessionState, bodies: &[SessionEventBody]) -> SessionState {
        bodies.iter().fold(state, |state, body| {
            let seq = state.last_seq + 1;
            let event = SessionEvent {
                seq,
                actor_id: None,
                at: seq * 1_000,
                body: body.clone(),
            };
            fold(state, &event)
        })
    }

    // A live session with check-ins 1..=n in that order, then `extra`.
    fn live(n: u128, extra: &[SessionEventBody]) -> SessionState {
        let mut bodies = vec![started()];
        bodies.extend((1..=n).map(checkin));
        bodies.extend_from_slice(extra);
        apply(SessionState::default(), &bodies)
    }

    fn station(n: u128) -> NextStation {
        NextStation::Station(id(n))
    }

    #[test]
    fn emergency_comes_before_priority_before_routine_when_unarranged() {
        let s = live(
            4,
            &[
                precedence(3, Precedence::Priority),
                precedence(4, Precedence::Emergency),
            ],
        );
        assert_eq!(next_station(&s), station(4));
        let s = apply(s, &[worked(4)]);
        assert_eq!(next_station(&s), station(3));
        let s = apply(s, &[worked(3)]);
        assert_eq!(next_station(&s), station(1));
    }

    #[test]
    fn within_a_tier_the_base_order_decides() {
        let s = live(
            4,
            &[
                precedence(2, Precedence::Priority),
                precedence(4, Precedence::Priority),
                arranged(&[4, 3, 2, 1], false),
            ],
        );
        assert_eq!(next_station(&s), station(4));
    }

    #[test]
    fn when_arranged_emergency_still_comes_first_then_base_order_ignoring_priority() {
        let s = live(
            4,
            &[
                precedence(3, Precedence::Priority),
                precedence(4, Precedence::Emergency),
                arranged(&[2, 3, 4, 1], true),
            ],
        );
        assert_eq!(next_station(&s), station(4));
        let s = apply(s, &[worked(4)]);
        assert_eq!(next_station(&s), station(2));
    }

    #[test]
    fn the_cursor_is_never_next() {
        let s = live(2, &[cursor(Some(1))]);
        assert_eq!(next_station(&s), station(2));
        let s = live(2, &[precedence(1, Precedence::Emergency), cursor(Some(1))]);
        assert_eq!(next_station(&s), station(2));
    }

    #[test]
    fn a_station_skipped_above_the_cursor_comes_before_those_below_it() {
        let s = live(4, &[worked(1), cursor(Some(3))]);
        assert_eq!(next_station(&s), station(2));
    }

    #[test]
    fn there_is_a_next_before_the_cursor_is_first_set() {
        let s = live(3, &[]);
        assert_eq!(s.working_check_in_id, None);
        assert_eq!(next_station(&s), station(1));
    }

    #[test]
    fn a_station_worked_in_an_earlier_round_is_a_candidate_again() {
        let s = live(
            2,
            &[
                worked(1),
                worked(2),
                SessionEventBody::RoundStarted { round: 2 },
            ],
        );
        assert_eq!(next_station(&s), station(1));
    }

    #[test]
    fn a_no_answer_is_re_offered_only_once_no_candidate_is_left() {
        let s = live(3, &[no_answer(1, 1)]);
        assert_eq!(next_station(&s), station(2));
        let s = apply(s, &[worked(2), worked(3)]);
        assert_eq!(next_station(&s), station(1));
    }

    #[test]
    fn a_second_no_answer_is_final_for_the_round() {
        let s = live(2, &[no_answer(1, 2), worked(2)]);
        assert_eq!(next_station(&s), NextStation::RoundComplete);
    }

    #[test]
    fn the_re_offer_pass_runs_in_base_order_whatever_the_precedence() {
        let s = live(
            3,
            &[
                precedence(3, Precedence::Emergency),
                no_answer(1, 1),
                worked(2),
                no_answer(3, 1),
            ],
        );
        assert_eq!(next_station(&s), station(1));
    }

    #[test]
    fn the_re_offer_pass_excludes_the_cursor() {
        let s = live(
            3,
            &[no_answer(1, 1), worked(2), no_answer(3, 1), cursor(Some(1))],
        );
        assert_eq!(next_station(&s), station(3));
    }

    #[test]
    fn a_check_in_arriving_during_the_re_offer_pass_is_next() {
        let s = live(2, &[no_answer(1, 1), worked(2), checkin(3)]);
        assert_eq!(next_station(&s), station(3));
    }

    #[test]
    fn the_round_is_complete_when_everyone_is_called_and_nobody_is_worked() {
        let s = live(2, &[worked(1), no_answer(2, 2)]);
        assert_eq!(next_station(&s), NextStation::RoundComplete);
        assert!(next_station(&s).round_complete());
        assert_eq!(next_station(&s).check_in_id(), None);
    }

    #[test]
    fn the_cursor_on_the_only_station_left_is_nothing_not_complete() {
        let s = live(2, &[worked(1), cursor(Some(2))]);
        assert_eq!(next_station(&s), NextStation::Nothing);
    }

    #[test]
    fn an_empty_roster_is_nothing() {
        assert_eq!(next_station(&live(0, &[])), NextStation::Nothing);
    }

    #[test]
    fn a_session_that_is_not_live_has_no_next() {
        let scheduled = apply(SessionState::default(), &[checkin(1)]);
        assert_eq!(next_station(&scheduled), NextStation::Nothing);
        let closed = live(2, &[worked(1), SessionEventBody::SessionClosed]);
        assert_eq!(next_station(&closed), NextStation::Nothing);
        let closed_and_done = live(1, &[worked(1), SessionEventBody::SessionClosed]);
        assert_eq!(next_station(&closed_and_done), NextStation::Nothing);
    }

    #[test]
    fn a_stalled_live_session_still_has_a_next() {
        let s = live(2, &[worked(1), SessionEventBody::NcsStalled]);
        assert_eq!(next_station(&s), station(2));
    }

    // An old log made only of worked-sets walks the roster, then an informal
    // second pass walks it again. Each step's answer is derived by hand from the
    // rule: a worked-set marks the station it leaves worked and marks nothing it
    // lands on.
    #[test]
    fn a_legacy_worked_set_log_yields_the_ruled_answers() {
        let steps: [(Option<SessionEventBody>, NextStation); 9] = [
            (None, station(1)),
            (Some(worked_set(Some(1))), station(2)),
            (Some(worked_set(Some(2))), station(3)),
            (Some(worked_set(Some(3))), NextStation::Nothing),
            (Some(worked_set(None)), NextStation::RoundComplete),
            (Some(worked_set(Some(1))), NextStation::Nothing),
            (Some(worked_set(Some(2))), NextStation::Nothing),
            (Some(worked_set(Some(3))), NextStation::Nothing),
            (Some(worked_set(None)), NextStation::RoundComplete),
        ];
        let mut state = live(3, &[]);
        for (index, (body, expected)) in steps.into_iter().enumerate() {
            if let Some(body) = body {
                state = apply(state, &[body]);
            }
            assert_eq!(next_station(&state), expected, "step {index}");
            assert_eq!(
                next_station(&state).round_complete(),
                expected == NextStation::RoundComplete,
                "step {index}"
            );
        }
    }

    mod properties {
        use super::*;
        use std::cell::Cell;

        use proptest::prelude::*;
        use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

        #[derive(Debug, Clone, Copy)]
        enum Life {
            Live,
            Stalled,
            Scheduled,
            Closed,
        }

        #[derive(Debug, Clone, Copy)]
        enum Shape {
            Mixed,
            Empty,
            EveryoneCalled,
            CursorHoldsTheLastOne,
        }

        #[derive(Debug, Clone)]
        struct Spec {
            life: Life,
            precedences: Vec<Precedence>,
            outcomes: Vec<Option<StationOutcome>>,
            earlier_round: bool,
            arrangement: Option<(Vec<u128>, bool)>,
            cursor: Option<usize>,
        }

        fn arb_precedence() -> impl Strategy<Value = Precedence> {
            prop_oneof![
                5 => Just(Precedence::Routine),
                2 => Just(Precedence::Priority),
                1 => Just(Precedence::Emergency),
            ]
        }

        fn arb_outcome() -> impl Strategy<Value = Option<StationOutcome>> {
            prop_oneof![
                4 => Just(None),
                3 => Just(Some(StationOutcome::Worked)),
                2 => Just(Some(StationOutcome::NoAnswer { attempts: 1 })),
                1 => Just(Some(StationOutcome::NoAnswer { attempts: 2 })),
            ]
        }

        fn arb_final() -> impl Strategy<Value = StationOutcome> {
            prop_oneof![
                Just(StationOutcome::Worked),
                Just(StationOutcome::NoAnswer { attempts: 2 }),
            ]
        }

        fn arb_called() -> impl Strategy<Value = StationOutcome> {
            prop_oneof![
                Just(StationOutcome::Worked),
                Just(StationOutcome::NoAnswer { attempts: 1 }),
                Just(StationOutcome::NoAnswer { attempts: 2 }),
            ]
        }

        fn arb_life() -> impl Strategy<Value = Life> {
            prop_oneof![
                8 => Just(Life::Live),
                1 => Just(Life::Stalled),
                1 => Just(Life::Scheduled),
                1 => Just(Life::Closed),
            ]
        }

        fn arb_shape() -> impl Strategy<Value = Shape> {
            prop_oneof![
                6 => Just(Shape::Mixed),
                1 => Just(Shape::Empty),
                2 => Just(Shape::EveryoneCalled),
                2 => Just(Shape::CursorHoldsTheLastOne),
            ]
        }

        // The shape picks the roster size and the outcomes, so the rare branches
        // (an empty roster, the re-offer pass, the cursor on the last station)
        // are generated on purpose rather than hoped for.
        fn arb_spec() -> impl Strategy<Value = Spec> {
            (arb_life(), arb_shape())
                .prop_flat_map(|(life, shape)| {
                    let sizes = match shape {
                        Shape::Empty => 0usize..=0,
                        _ => 1usize..=6,
                    };
                    (Just(life), Just(shape), sizes)
                })
                .prop_flat_map(|(life, shape, n)| {
                    let ids: Vec<u128> = (1..=n as u128).collect();
                    (
                        Just(life),
                        Just(shape),
                        prop::collection::vec(arb_precedence(), n),
                        prop::collection::vec(arb_outcome(), n),
                        prop::collection::vec(arb_final(), n),
                        prop::collection::vec(arb_called(), n),
                        any::<bool>(),
                        proptest::option::weighted(
                            0.5,
                            (Just(ids).prop_shuffle(), prop::bool::weighted(0.75)),
                        ),
                        proptest::option::weighted(0.6, 0..n.max(1)),
                    )
                })
                .prop_map(
                    |(
                        life,
                        shape,
                        precedences,
                        mixed,
                        finals,
                        called,
                        earlier_round,
                        arrangement,
                        cursor,
                    )| {
                        let n = precedences.len();
                        let cursor = cursor.filter(|_| n > 0);
                        let (outcomes, cursor) = match shape {
                            Shape::Mixed | Shape::Empty => (mixed, cursor),
                            Shape::EveryoneCalled => {
                                (called.into_iter().map(Some).collect(), cursor)
                            }
                            Shape::CursorHoldsTheLastOne => {
                                let last = cursor.unwrap_or(0);
                                let outcomes = finals
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, f)| if i == last { None } else { Some(f) })
                                    .collect();
                                (outcomes, Some(last))
                            }
                        };
                        Spec {
                            life,
                            precedences,
                            outcomes,
                            earlier_round,
                            arrangement,
                            cursor,
                        }
                    },
                )
        }

        fn build(spec: &Spec) -> SessionState {
            let n = spec.precedences.len() as u128;
            let mut bodies = Vec::new();
            if !matches!(spec.life, Life::Scheduled) {
                bodies.push(started());
            }
            bodies.extend((1..=n).map(checkin));
            for (i, p) in spec.precedences.iter().enumerate() {
                if *p != Precedence::Routine {
                    bodies.push(precedence(i as u128 + 1, *p));
                }
            }
            if spec.earlier_round {
                bodies.extend((1..=n).map(worked));
                bodies.push(SessionEventBody::RoundStarted { round: 2 });
            }
            if let Some((order, by_ncs)) = &spec.arrangement {
                bodies.push(arranged(order, *by_ncs));
            }
            for (i, o) in spec.outcomes.iter().enumerate() {
                if o.is_some() {
                    bodies.push(outcome(i as u128 + 1, *o));
                }
            }
            if let Some(c) = spec.cursor {
                bodies.push(cursor(Some(c as u128 + 1)));
            }
            match spec.life {
                Life::Stalled => bodies.push(SessionEventBody::NcsStalled),
                Life::Closed => bodies.push(SessionEventBody::SessionClosed),
                Life::Live | Life::Scheduled => {}
            }
            apply(SessionState::default(), &bodies)
        }

        fn is_candidate(state: &SessionState, entry: &RosterEntry) -> bool {
            entry.outcome.is_none() && state.working_check_in_id != Some(entry.check_in_id)
        }

        fn is_re_offerable(state: &SessionState, entry: &RosterEntry) -> bool {
            entry.outcome == Some(StationOutcome::NoAnswer { attempts: 1 })
                && state.working_check_in_id != Some(entry.check_in_id)
        }

        fn candidates(state: &SessionState) -> Vec<&RosterEntry> {
            state
                .roster
                .iter()
                .filter(|e| is_candidate(state, e))
                .collect()
        }

        fn entry(state: &SessionState, id: Uuid) -> Option<&RosterEntry> {
            state.roster.iter().find(|e| e.check_in_id == id)
        }

        fn position(state: &SessionState, id: Uuid) -> usize {
            state
                .roster
                .iter()
                .position(|e| e.check_in_id == id)
                .expect("a roster member")
        }

        fn check(state: &SessionState) -> Result<(), TestCaseError> {
            let answer = next_station(state);
            let live = state.lifecycle == SessionLifecycle::Live;
            let candidates = candidates(state);
            let anything_left = state
                .roster
                .iter()
                .any(|e| is_candidate(state, e) || is_re_offerable(state, e));

            prop_assert_eq!(answer, next_station(state), "deterministic");
            prop_assert_eq!(
                answer == NextStation::RoundComplete,
                live && !state.roster.is_empty()
                    && state.working_check_in_id.is_none()
                    && !anything_left,
                "round complete exactly when live, non-empty, nobody worked and nothing left"
            );
            if !live {
                prop_assert_eq!(answer, NextStation::Nothing, "not live");
            }
            let Some(next) = answer.check_in_id() else {
                if live && anything_left {
                    return Err(TestCaseError::fail("a station was left but none was next"));
                }
                return Ok(());
            };
            let chosen = entry(state, next);
            prop_assert!(chosen.is_some(), "the next station is a roster member");
            let chosen = chosen.expect("checked above");
            prop_assert_ne!(Some(next), state.working_check_in_id, "never the cursor");
            match chosen.outcome {
                None => {}
                Some(StationOutcome::NoAnswer { attempts: 1 }) => {
                    prop_assert!(
                        candidates.is_empty(),
                        "a re-offer only when no candidate is left"
                    );
                    let earlier_re_offer = state.roster.iter().any(|e| {
                        is_re_offerable(state, e)
                            && position(state, e.check_in_id) < position(state, next)
                    });
                    prop_assert!(!earlier_re_offer, "the re-offer pass runs in base order");
                }
                other => {
                    return Err(TestCaseError::fail(format!(
                        "next has a final outcome {other:?}"
                    )));
                }
            }
            if let Some(first_emergency) = candidates
                .iter()
                .find(|e| e.precedence == Precedence::Emergency)
            {
                prop_assert_eq!(
                    next,
                    first_emergency.check_in_id,
                    "an Emergency is never passed over"
                );
            }
            if !state.arranged && chosen.outcome.is_none() {
                let passed_over = candidates.iter().any(|e| {
                    e.precedence.sort_rank() < chosen.precedence.sort_rank()
                        || (e.precedence == chosen.precedence
                            && position(state, e.check_in_id) < position(state, next))
                });
                prop_assert!(
                    !passed_over,
                    "no higher-precedence or earlier candidate passed over"
                );
            }
            // A non-Emergency choice means no Emergency candidate exists, so
            // under an arrangement every earlier candidate was passed over.
            if state.arranged
                && chosen.outcome.is_none()
                && chosen.precedence != Precedence::Emergency
            {
                let earlier = candidates
                    .iter()
                    .any(|e| position(state, e.check_in_id) < position(state, next));
                prop_assert!(
                    !earlier,
                    "when arranged, the earliest candidate in base order is next"
                );
            }
            if state.arranged {
                for flip in candidates
                    .iter()
                    .filter(|e| e.precedence != Precedence::Emergency)
                {
                    let mut flipped = state.clone();
                    let target = flipped
                        .roster
                        .iter_mut()
                        .find(|e| e.check_in_id == flip.check_in_id)
                        .expect("a roster member");
                    target.precedence = match target.precedence {
                        Precedence::Priority => Precedence::Routine,
                        _ => Precedence::Priority,
                    };
                    prop_assert_eq!(
                        next_station(&flipped),
                        answer,
                        "Priority moves nothing when arranged"
                    );
                }
            }
            Ok(())
        }

        #[derive(Default)]
        struct Hits {
            emergency: Cell<u32>,
            priority: Cell<u32>,
            arranged: Cell<u32>,
            re_offer: Cell<u32>,
            empty: Cell<u32>,
            cursor_holds_the_last_one: Cell<u32>,
        }

        fn bump(counter: &Cell<u32>) {
            counter.set(counter.get() + 1);
        }

        fn count(hits: &Hits, state: &SessionState) {
            let candidates = candidates(state);
            if state.lifecycle != SessionLifecycle::Live {
                return;
            }
            if candidates
                .iter()
                .any(|e| e.precedence == Precedence::Emergency)
            {
                bump(&hits.emergency);
            }
            if candidates
                .iter()
                .any(|e| e.precedence == Precedence::Priority)
            {
                bump(&hits.priority);
            }
            if state.arranged && !candidates.is_empty() {
                bump(&hits.arranged);
            }
            if candidates.is_empty() && state.roster.iter().any(|e| is_re_offerable(state, e)) {
                bump(&hits.re_offer);
            }
            if state.roster.is_empty() {
                bump(&hits.empty);
            }
            let cursor_unresolved = state
                .working_check_in_id
                .and_then(|c| entry(state, c))
                .is_some_and(|e| {
                    e.outcome.is_none()
                        || e.outcome == Some(StationOutcome::NoAnswer { attempts: 1 })
                });
            let others_left = state
                .roster
                .iter()
                .any(|e| is_candidate(state, e) || is_re_offerable(state, e));
            if cursor_unresolved && !others_left {
                bump(&hits.cursor_holds_the_last_one);
            }
        }

        const CASES: u32 = 256;
        const MIN_HITS: u32 = 5;

        // Driven by hand rather than through `proptest!` so the branch counters
        // survive the run and can be asserted: a generator that stopped reaching
        // a branch would otherwise leave its properties green and vacuous. The
        // seed is fixed so the counts cannot flake.
        #[test]
        fn next_station_holds_its_properties_over_weighted_states() {
            let config = Config {
                cases: CASES,
                failure_persistence: None,
                ..Config::default()
            };
            let mut runner =
                TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
            let hits = Hits::default();
            let result = runner.run(&arb_spec(), |spec| {
                let state = build(&spec);
                count(&hits, &state);
                check(&state)
            });
            if let Err(failure) = result {
                panic!("{failure}");
            }
            for (branch, counter) in [
                ("emergency candidate", &hits.emergency),
                ("priority candidate", &hits.priority),
                ("arranged", &hits.arranged),
                ("re-offer pass", &hits.re_offer),
                ("empty roster", &hits.empty),
                ("cursor holds the last one", &hits.cursor_holds_the_last_one),
            ] {
                assert!(
                    counter.get() >= MIN_HITS,
                    "branch {branch} hit {} times, below {MIN_HITS}",
                    counter.get()
                );
            }
        }
    }
}
