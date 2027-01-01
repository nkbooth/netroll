// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The two commands that set the roster's base order, as pure planners: net
//! control's arrangement and the precedence reorder. Each takes the state
//! replayed under the session lock and returns the event to append, if any.

use std::collections::HashSet;

use thiserror::Error;
use uuid::Uuid;

use crate::event::SessionEventBody;
use crate::fold::{SessionState, order_by_precedence};

/// Why an arrangement was refused. Nothing is appended for any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ArrangeRefusal {
    /// The order names one station twice; a 400.
    #[error("the order names a station twice")]
    Duplicate,
    /// The caller's order seq is not the session's: the roster's membership or
    /// order changed since it was read; a 409.
    #[error("the roster changed since it was read")]
    StaleOrder,
    /// The order is not a permutation of the roster the caller's token
    /// describes: it misses a station or names one not on it; a 400.
    #[error("the order is not a permutation of the roster")]
    NotThePermutation,
}

/// Plans net control's arrangement of the base order.
///
/// Checked in this order: a duplicate id (needs no state), then the token, then
/// membership. A matching token means the caller saw this exact membership, so a
/// mismatch after it is a malformed request; behind a stale token it is
/// reported as stale and the caller refetches. Returns `Ok(None)` when `order`
/// is already the base order of an arranged roster. The cursor's position is
/// not checked: only the client knows whether moving it was intended.
pub fn plan_arrangement(
    state: &SessionState,
    expected_order_seq: u64,
    order: &[Uuid],
) -> Result<Option<SessionEventBody>, ArrangeRefusal> {
    let seen = distinct(order)?;
    if expected_order_seq != state.order_seq {
        return Err(ArrangeRefusal::StaleOrder);
    }
    let on_roster: HashSet<Uuid> = state.roster.iter().map(|e| e.check_in_id).collect();
    if seen != on_roster {
        return Err(ArrangeRefusal::NotThePermutation);
    }
    if state.arranged && base_order(state) == order {
        return Ok(None);
    }
    Ok(Some(SessionEventBody::RosterArranged {
        order: order.to_vec(),
        arranged: true,
    }))
}

/// Refuses an order naming a station twice. Needs no state, so the HTTP
/// boundary runs it before authorization and the planner runs it again.
pub fn refuse_duplicates(order: &[Uuid]) -> Result<(), ArrangeRefusal> {
    distinct(order).map(|_| ())
}

fn distinct(order: &[Uuid]) -> Result<HashSet<Uuid>, ArrangeRefusal> {
    let mut seen = HashSet::with_capacity(order.len());
    if order.iter().all(|id| seen.insert(*id)) {
        Ok(seen)
    } else {
        Err(ArrangeRefusal::Duplicate)
    }
}

/// Plans the precedence reorder: the precedence order, recorded as a
/// `roster.arranged` with `arranged: false` so it clears an arrangement.
///
/// `None` only when the roster is unarranged and already in precedence order,
/// so a redundant click neither grows the log nor moves the order seq under
/// another operator's arrangement. An arranged roster always gets the event,
/// identical order included, because clearing the arrangement is a change.
pub fn plan_precedence(state: &SessionState) -> Option<SessionEventBody> {
    let precedence = order_by_precedence(&state.roster);
    if !state.arranged && precedence == base_order(state) {
        return None;
    }
    Some(SessionEventBody::RosterArranged {
        order: precedence,
        arranged: false,
    })
}

fn base_order(state: &SessionState) -> Vec<Uuid> {
    state.roster.iter().map(|e| e.check_in_id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check_in::{CheckInSource, Precedence, StayingStatus};
    use crate::event::SessionEvent;
    use crate::fold::replay;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn ids(ns: &[u128]) -> Vec<Uuid> {
        ns.iter().copied().map(id).collect()
    }

    fn event(seq: u64, body: SessionEventBody) -> SessionEvent {
        SessionEvent {
            seq,
            actor_id: None,
            at: seq,
            body,
        }
    }

    fn checkin(seq: u64, n: u128) -> SessionEvent {
        event(
            seq,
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
            },
        )
    }

    // Live; stations 1, 2, 3 in check-in order; the last add is seq 4.
    fn three() -> Vec<SessionEvent> {
        vec![
            event(
                1,
                SessionEventBody::SessionStarted {
                    ncs_callsign: None,
                    definition_id: id(900),
                    definition_version: 1,
                },
            ),
            checkin(2, 1),
            checkin(3, 2),
            checkin(4, 3),
        ]
    }

    fn state_after(extra: Vec<SessionEvent>) -> SessionState {
        replay(&[three(), extra].concat(), 0)
    }

    fn arrangement(order: &[u128], arranged: bool) -> SessionEventBody {
        SessionEventBody::RosterArranged {
            order: ids(order),
            arranged,
        }
    }

    // Station 3 raised to emergency, so precedence order is 3, 1, 2.
    fn three_with_an_emergency(seq: u64) -> SessionEvent {
        event(
            seq,
            SessionEventBody::CheckinUpdated {
                check_in_id: id(3),
                callsign: crate::callsign::parse_callsign("W1AW").expect("valid"),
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
            },
        )
    }

    #[test]
    fn a_valid_permutation_with_the_current_token_is_an_arrangement() {
        assert_eq!(
            plan_arrangement(&state_after(vec![]), 4, &ids(&[3, 1, 2])),
            Ok(Some(arrangement(&[3, 1, 2], true)))
        );
    }

    #[test]
    fn a_duplicate_is_refused_before_the_token_and_membership() {
        let state = state_after(vec![]);
        for (token, order) in [(4, vec![1, 1, 2, 3]), (3, vec![2, 2]), (4, vec![9, 9])] {
            assert_eq!(
                plan_arrangement(&state, token, &ids(&order)),
                Err(ArrangeRefusal::Duplicate),
                "{token} {order:?}"
            );
        }
    }

    #[test]
    fn a_stale_token_is_refused_before_membership() {
        let state = state_after(vec![]);
        for order in [vec![3, 1, 2], vec![1, 2], vec![1, 2, 3, 4]] {
            assert_eq!(
                plan_arrangement(&state, 3, &ids(&order)),
                Err(ArrangeRefusal::StaleOrder),
                "{order:?}"
            );
        }
    }

    #[test]
    fn an_order_missing_or_adding_a_station_is_not_the_permutation() {
        let state = state_after(vec![event(
            5,
            SessionEventBody::CheckinRemoved { check_in_id: id(2) },
        )]);
        for order in [vec![3], vec![3, 1, 2], vec![3, 1, 9], vec![]] {
            assert_eq!(
                plan_arrangement(&state, 5, &ids(&order)),
                Err(ArrangeRefusal::NotThePermutation),
                "{order:?}"
            );
        }
    }

    #[test]
    fn the_same_order_on_an_arranged_roster_is_a_no_op() {
        let state = state_after(vec![event(5, arrangement(&[3, 1, 2], true))]);
        assert_eq!(plan_arrangement(&state, 5, &ids(&[3, 1, 2])), Ok(None));
    }

    #[test]
    fn the_same_order_on_an_unarranged_roster_records_the_choice() {
        let state = state_after(vec![]);
        assert_eq!(
            plan_arrangement(&state, 4, &ids(&[1, 2, 3])),
            Ok(Some(arrangement(&[1, 2, 3], true)))
        );
        let cleared = state_after(vec![event(5, arrangement(&[1, 2, 3], false))]);
        assert_eq!(
            plan_arrangement(&cleared, 5, &ids(&[1, 2, 3])),
            Ok(Some(arrangement(&[1, 2, 3], true)))
        );
    }

    #[test]
    fn an_empty_roster_accepts_the_empty_order() {
        let state = replay(&three()[..1], 0);
        assert_eq!(
            plan_arrangement(&state, 0, &[]),
            Ok(Some(arrangement(&[], true)))
        );
        let arranged = replay(
            &[
                three()[..1].to_vec(),
                vec![event(2, arrangement(&[], true))],
            ]
            .concat(),
            0,
        );
        assert_eq!(plan_arrangement(&arranged, 2, &[]), Ok(None));
    }

    #[test]
    fn moving_the_cursor_entry_to_another_index_is_accepted() {
        let state = state_after(vec![event(
            5,
            SessionEventBody::CursorMoved {
                check_in_id: Some(id(1)),
            },
        )]);
        assert_eq!(state.working_check_in_id, Some(id(1)));
        assert_eq!(
            plan_arrangement(&state, 4, &ids(&[2, 3, 1])),
            Ok(Some(arrangement(&[2, 3, 1], true)))
        );
    }

    #[test]
    fn precedence_on_an_unarranged_sorted_roster_is_a_no_op() {
        assert_eq!(plan_precedence(&state_after(vec![])), None);
    }

    #[test]
    fn precedence_on_an_unarranged_unsorted_roster_records_the_precedence_order() {
        let state = state_after(vec![three_with_an_emergency(5)]);
        assert_eq!(
            plan_precedence(&state),
            Some(arrangement(&[3, 1, 2], false))
        );
    }

    #[test]
    fn precedence_on_an_arranged_roster_clears_it_even_when_nothing_moves() {
        let sorted_but_arranged = state_after(vec![event(5, arrangement(&[1, 2, 3], true))]);
        assert_eq!(
            plan_precedence(&sorted_but_arranged),
            Some(arrangement(&[1, 2, 3], false))
        );
        // The sort is stable over the base, so one tier keeps the arranged order.
        let one_tier = state_after(vec![event(5, arrangement(&[2, 3, 1], true))]);
        assert_eq!(
            plan_precedence(&one_tier),
            Some(arrangement(&[2, 3, 1], false))
        );
    }

    #[test]
    fn precedence_on_an_empty_roster_is_a_no_op() {
        assert_eq!(plan_precedence(&replay(&three()[..1], 0)), None);
    }

    #[test]
    fn the_precedence_order_is_the_one_the_fold_helper_computes() {
        let state = state_after(vec![three_with_an_emergency(5)]);
        assert_eq!(
            plan_precedence(&state),
            Some(SessionEventBody::RosterArranged {
                order: order_by_precedence(&state.roster),
                arranged: false,
            })
        );
    }

    #[test]
    fn a_duplicate_is_refused_with_no_roster_at_all() {
        assert_eq!(
            plan_arrangement(&SessionState::default(), 0, &ids(&[5, 5])),
            Err(ArrangeRefusal::Duplicate)
        );
    }
}
