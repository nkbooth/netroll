// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! What each refusal of a use case answers over HTTP, and the sentence a person
//! reads. No arm is a wildcard, so a new refusal does not compile until placed.

use netroll_domain::net::connection::ViaError;

use crate::http::problem::ApiError;
use crate::http::profile_field_message;
use crate::use_cases::add_check_in::AddCheckInError;
use crate::use_cases::check_in_fields::CheckInFieldError;
use crate::use_cases::edit_check_in::EditCheckInError;
use crate::use_cases::session_access::AccessError;

impl From<AccessError> for ApiError {
    fn from(refusal: AccessError) -> Self {
        match refusal {
            AccessError::NotFound => ApiError::NetSessionNotFound,
            AccessError::Forbidden => ApiError::Forbidden,
            AccessError::Storage(error) => error.into(),
        }
    }
}

impl From<CheckInFieldError> for ApiError {
    // A [`ProfileError`](netroll_domain::profile::ProfileError) goes through
    // `profile_field_message` rather than its own `Display`. That `Display` is a
    // FRAGMENT — "must be 2000 characters or fewer" — with no subject; rendered
    // straight into `detail` it named no field and matched neither register
    // `problem.rs` codifies. A note renders in the same section-level alert as name
    // and location, so it takes the same whole-request sentence they do.
    fn from(refusal: CheckInFieldError) -> Self {
        match refusal {
            CheckInFieldError::Callsign(e) => ApiError::CallsignInvalid(e.to_string()),
            CheckInFieldError::Name(e) => ApiError::validation(profile_field_message("name", e)),
            CheckInFieldError::Location(e) => {
                ApiError::validation(profile_field_message("location", e))
            }
            CheckInFieldError::Grid(e) => ApiError::GridInvalid(e.to_string()),
            CheckInFieldError::SignalReport(e) => {
                ApiError::SignalReportInvalid(profile_field_message("signal report", e))
            }
            CheckInFieldError::Staying(e) => ApiError::StayingInvalid(e.to_string()),
            CheckInFieldError::Precedence(e) => ApiError::PrecedenceInvalid(e.to_string()),
            CheckInFieldError::Traffic(e) => ApiError::TrafficInvalid(e.to_string()),
            CheckInFieldError::Note(e) => ApiError::NoteInvalid(profile_field_message("note", e)),
            CheckInFieldError::Via(e) => ApiError::ViaInvalid(via_field_message(e)),
            CheckInFieldError::UnknownConnection => ApiError::NetConnectionNotFound,
            CheckInFieldError::RelayedBy(e) => ApiError::RelayedByInvalid(e.to_string()),
        }
    }
}

impl From<AddCheckInError> for ApiError {
    fn from(refusal: AddCheckInError) -> Self {
        match refusal {
            AddCheckInError::Access(refusal) => refusal.into(),
            AddCheckInError::Session(refusal) => ApiError::SessionTransition(refusal),
            AddCheckInError::Field(refusal) => refusal.into(),
            AddCheckInError::Forbidden => ApiError::Forbidden,
            AddCheckInError::AccountGone => ApiError::Unauthenticated,
            AddCheckInError::EmailUnverified => ApiError::EmailUnverified,
            AddCheckInError::CallsignRequired => ApiError::CallsignRequired,
            AddCheckInError::Blocked => ApiError::AccountBlocked,
            AddCheckInError::RateLimited { retry_after_secs } => {
                ApiError::RateLimited { retry_after_secs }
            }
            AddCheckInError::Storage(error) => error.into(),
            AddCheckInError::PostCommit(panicked) => panicked.into(),
        }
    }
}

impl From<EditCheckInError> for ApiError {
    fn from(refusal: EditCheckInError) -> Self {
        match refusal {
            EditCheckInError::Access(refusal) => refusal.into(),
            EditCheckInError::Session(refusal) => ApiError::SessionTransition(refusal),
            EditCheckInError::LockHeld { holder_callsign } => ApiError::LockHeld(holder_callsign),
            EditCheckInError::Field(refusal) => refusal.into(),
            EditCheckInError::Forbidden => ApiError::Forbidden,
            EditCheckInError::StaleVersion => ApiError::StaleVersion,
            EditCheckInError::Storage(error) => error.into(),
            EditCheckInError::PostCommit(panicked) => panicked.into(),
        }
    }
}

/// Renders a [`ViaError`] as a whole-request sentence that names the WAY IN.
///
/// The bounded-text half reuses [`profile_field_message`] with `"way in"` as the
/// subject, so the length and illegal-character sentences read exactly like
/// name's and location's; the blank half has its own words, because "must be 64
/// characters or fewer" says nothing about a value that is empty.
fn via_field_message(error: ViaError) -> String {
    match error {
        ViaError::Blank => {
            "The way in has no words in it — say which way in, or leave it unrecorded.".to_owned()
        }
        ViaError::Text(e) => profile_field_message("way in", e),
    }
}

#[cfg(test)]
mod tests {
    use netroll_domain::callsign::parse_callsign;
    use netroll_domain::check_in::{Precedence, StayingStatus, parse_traffic_count};
    use netroll_domain::ports::storage::{StorageError, StorageFault};
    use netroll_domain::profile::{ProfileError, parse_grid};
    use netroll_domain::session_sm::SessionTransitionError;

    use super::*;
    use crate::post_commit::PostCommitPanicked;

    fn assert_answers<R: Into<ApiError>>(cases: Vec<(R, ApiError)>) {
        for (refusal, expected) in cases {
            assert_eq!(format!("{:?}", refusal.into()), format!("{expected:?}"));
        }
    }

    fn down() -> StorageError {
        StorageFault::Other.into()
    }

    #[test]
    fn each_field_refusal_answers_for_its_own_field() {
        use CheckInFieldError as F;
        let long = || ProfileError::TooLong { max_chars: 9 };
        let callsign = || parse_callsign("!!").unwrap_err();
        let grid = parse_grid("!!").unwrap_err();
        let staying = StayingStatus::try_from("nope").unwrap_err();
        let precedence = Precedence::try_from("nope").unwrap_err();
        let traffic = parse_traffic_count(Some(-1)).unwrap_err();
        let validation = |field| ApiError::validation(profile_field_message(field, long()));
        assert_answers(vec![
            (
                F::Callsign(callsign()),
                ApiError::CallsignInvalid(callsign().to_string()),
            ),
            (
                F::RelayedBy(callsign()),
                ApiError::RelayedByInvalid(callsign().to_string()),
            ),
            (F::Name(long()), validation("name")),
            (F::Location(long()), validation("location")),
            (F::Grid(grid), ApiError::GridInvalid(grid.to_string())),
            (
                F::SignalReport(long()),
                ApiError::SignalReportInvalid(profile_field_message("signal report", long())),
            ),
            (
                F::Staying(staying.clone()),
                ApiError::StayingInvalid(staying.to_string()),
            ),
            (
                F::Precedence(precedence.clone()),
                ApiError::PrecedenceInvalid(precedence.to_string()),
            ),
            (
                F::Traffic(traffic.clone()),
                ApiError::TrafficInvalid(traffic.to_string()),
            ),
            (
                F::Note(long()),
                ApiError::NoteInvalid(profile_field_message("note", long())),
            ),
            (
                F::Via(ViaError::Text(long())),
                ApiError::ViaInvalid(profile_field_message("way in", long())),
            ),
            (
                F::Via(ViaError::Blank),
                ApiError::ViaInvalid(
                    "The way in has no words in it — say which way in, or leave it unrecorded."
                        .to_owned(),
                ),
            ),
            (F::UnknownConnection, ApiError::NetConnectionNotFound),
        ]);
    }

    #[test]
    fn each_refused_add_answers_what_it_did_from_the_handler() {
        use AddCheckInError as E;
        assert_answers(vec![
            (
                E::Access(AccessError::NotFound),
                ApiError::NetSessionNotFound,
            ),
            (E::Access(AccessError::Forbidden), ApiError::Forbidden),
            (E::Access(AccessError::Storage(down())), down().into()),
            (
                E::Session(SessionTransitionError::AlreadyClosed),
                ApiError::SessionTransition(SessionTransitionError::AlreadyClosed),
            ),
            (
                E::Field(CheckInFieldError::UnknownConnection),
                ApiError::NetConnectionNotFound,
            ),
            (E::Forbidden, ApiError::Forbidden),
            (E::AccountGone, ApiError::Unauthenticated),
            (E::EmailUnverified, ApiError::EmailUnverified),
            (E::CallsignRequired, ApiError::CallsignRequired),
            (E::Blocked, ApiError::AccountBlocked),
            (
                E::RateLimited {
                    retry_after_secs: 7,
                },
                ApiError::RateLimited {
                    retry_after_secs: 7,
                },
            ),
            (E::Storage(down()), down().into()),
            (
                E::PostCommit(PostCommitPanicked),
                ApiError::Panicked("post-commit step panicked"),
            ),
        ]);
    }

    #[test]
    fn each_refused_edit_answers_what_it_did_from_the_handler() {
        use EditCheckInError as E;
        assert_answers(vec![
            (
                E::Access(AccessError::NotFound),
                ApiError::NetSessionNotFound,
            ),
            (E::Access(AccessError::Forbidden), ApiError::Forbidden),
            (E::Access(AccessError::Storage(down())), down().into()),
            (
                E::Session(SessionTransitionError::AlreadyClosed),
                ApiError::SessionTransition(SessionTransitionError::AlreadyClosed),
            ),
            (
                E::LockHeld {
                    holder_callsign: "W1AW".to_owned(),
                },
                ApiError::LockHeld("W1AW".to_owned()),
            ),
            (
                E::Field(CheckInFieldError::UnknownConnection),
                ApiError::NetConnectionNotFound,
            ),
            (E::Forbidden, ApiError::Forbidden),
            (E::StaleVersion, ApiError::StaleVersion),
            (E::Storage(down()), down().into()),
            (
                E::PostCommit(PostCommitPanicked),
                ApiError::Panicked("post-commit step panicked"),
            ),
        ]);
    }
}
