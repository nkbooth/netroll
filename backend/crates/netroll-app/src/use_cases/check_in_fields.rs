// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Check-in field parsing, shared by add and edit. Each refusal names its field
//! and holds the domain's error; the sentence a person reads is written in `http/`.
//! The net note takes its parser from here too.

use netroll_domain::callsign::{Callsign, CallsignError, parse_callsign};
use netroll_domain::check_in::{
    Location, Name, Note, PrecedenceParseError, SignalReport, StayingParseError, StayingStatus,
    TrafficCountError, parse_location, parse_name, parse_note, parse_signal_report,
};
use netroll_domain::net::connection::{Via, ViaError, parse_via_text};
use netroll_domain::net::wire::ViaWire;
use netroll_domain::ports::live::NetSessionRow;
use netroll_domain::profile::{Grid, GridError, ProfileError, parse_grid};

use crate::undefinable::Undefinable;

/// A submitted check-in field that was refused, by field.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum CheckInFieldError {
    /// The station's own callsign, or the stored one of whoever is acting.
    #[error("callsign: {0}")]
    Callsign(CallsignError),
    /// The operator's name.
    #[error("name: {0}")]
    Name(ProfileError),
    /// The free-text location.
    #[error("location: {0}")]
    Location(ProfileError),
    /// The Maidenhead grid.
    #[error("grid: {0}")]
    Grid(GridError),
    /// The signal report.
    #[error("signal report: {0}")]
    SignalReport(ProfileError),
    /// The staying token.
    #[error("staying: {0}")]
    Staying(StayingParseError),
    /// The precedence token.
    #[error("precedence: {0}")]
    Precedence(PrecedenceParseError),
    /// The traffic count.
    #[error("traffic: {0}")]
    Traffic(TrafficCountError),
    /// Any of the three notes.
    #[error("note: {0}")]
    Note(ProfileError),
    /// The operator's own words for a way in.
    #[error("way in: {0}")]
    Via(ViaError),
    /// A way in that this session's snapshot does not hold.
    #[error("way in: no such connection")]
    UnknownConnection,
    /// The relaying station, which is never the check-in's own callsign.
    #[error("relayed by: {0}")]
    RelayedBy(CallsignError),
}

/// Parses an optional `staying` wire token: an omitted/`None` field defaults to
/// `in-and-out`; an unknown token is a 400 carrying the domain error's
/// bounded, control/bidi-sanitized `Display` echo. Shared by the check-in add
/// (staff + self) and edit paths so the default/echo posture is identical.
pub(crate) fn parse_staying(submitted: Option<&str>) -> Result<StayingStatus, CheckInFieldError> {
    match submitted {
        Some(token) => StayingStatus::try_from(token).map_err(CheckInFieldError::Staying),
        None => Ok(StayingStatus::default()),
    }
}

/// Parses an optional PUT-replace name field: `None`/blank-after-trim clears it,
/// anything else must pass [`parse_name`]. Mirrors the profile
/// `parse_profile_field` idiom.
pub(crate) fn parse_edit_name(submitted: Option<&str>) -> Result<Option<Name>, CheckInFieldError> {
    match submitted {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => parse_name(s).map_err(CheckInFieldError::Name),
    }
}

/// Parses an optional PUT-replace location field.
pub(crate) fn parse_edit_location(
    submitted: Option<&str>,
) -> Result<Option<Location>, CheckInFieldError> {
    match submitted {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => parse_location(s).map_err(CheckInFieldError::Location),
    }
}

/// Parses an optional PUT-replace grid field: `None`/blank-after-trim clears it,
/// anything else must pass the SAME [`netroll_domain::profile::parse_grid`]
/// grammar the profile and net-definition paths use — there is exactly one
/// Maidenhead parser. The blank arm is
/// load-bearing and not symmetric with `parse_edit_location`: `parse_grid("")`
/// returns `Err(GridError::Empty)` where `parse_location("")` returns `Ok`, so
/// without it the modal's deliberate `""`-to-clear would 400 instead of clearing.
pub(crate) fn parse_edit_grid(submitted: Option<&str>) -> Result<Option<Grid>, CheckInFieldError> {
    match submitted {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => parse_grid(s).map(Some).map_err(CheckInFieldError::Grid),
    }
}

/// Parses an optional PUT-replace note field: `None`/blank-after-
/// trim clears it, anything else must pass [`parse_note`]. An over-bound note is a
/// 400 `/errors/note-invalid`.
pub(crate) fn parse_edit_note(submitted: Option<&str>) -> Result<Option<Note>, CheckInFieldError> {
    match submitted {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => parse_note(s).map_err(CheckInFieldError::Note),
    }
}

/// Parses an optional PUT-replace `relayedBy` field:
/// `None`/blank-after-trim clears it, anything else must pass the shipped
/// [`parse_callsign`] — the SAME guard the check-in's own callsign uses, so a
/// relaying station is recorded and normalized the way every other station in
/// this system is.
///
/// The rejection is [`CheckInFieldError::RelayedBy`] and NOT
/// [`CheckInFieldError::Callsign`]: reusing the latter compiles and validates
/// correctly, then tells the operator their CALLSIGN is wrong on a request whose
/// callsign was fine. An error names the faulting field.
pub(crate) fn parse_edit_relayed_by(
    submitted: Option<&str>,
) -> Result<Option<Callsign>, CheckInFieldError> {
    match submitted {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => Ok(Some(
            parse_callsign(s).map_err(CheckInFieldError::RelayedBy)?,
        )),
    }
}

/// Resolves a submitted `via` against the session's FROZEN snapshot.
///
/// A `connection` id the snapshot does not hold is REFUSED with the same
/// `/errors/net-connection-not-found` 404 `change_frequency` uses, and no event
/// is appended. Resolving against the SNAPSHOT and not the definition's current
/// connections is deliberate: the session replays from its own copy, and a
/// connection the owner has since deleted is still a legitimate `via` for a
/// check-in this session logged.
///
/// This makes `ViaDisplay::Unresolvable` RARE, not unreachable — a row written
/// by a newer deploy during a rollback, or a hand-edited payload, still reaches
/// it — so nothing downstream may stub that case out.
///
/// The free-text arm goes through the domain's own
/// [`netroll_domain::net::connection::parse_via_text`] — a SINGLE-LINE guard
/// bounded at [`netroll_domain::net::connection::MAX_VIA_CHARS`], not
/// `parse_note`'s 2000 multi-line characters: a way in is a one-line chip beside
/// a callsign on the unauthenticated public roster, and the note guard would
/// have let 2000 characters of multi-line prose onto that page.
/// Blank-after-trim is REFUSED rather than folded to `None` — a body that says
/// `{"kind":"unlisted"}` has asserted a way in exists, and answering 200 with
/// "nobody recorded one" rewrites what the operator said.
pub(crate) fn parse_via(
    submitted: Option<&ViaWire>,
    session: &NetSessionRow,
) -> Result<Option<Via>, CheckInFieldError> {
    match submitted {
        None => Ok(None),
        Some(ViaWire::Connection { connection_id }) => {
            if session
                .definition_snapshot
                .connections
                .iter()
                .any(|c| c.id == *connection_id)
            {
                Ok(Some(Via::Connection(*connection_id)))
            } else {
                Err(CheckInFieldError::UnknownConnection)
            }
        }
        Some(ViaWire::Unlisted { text }) => parse_via_text(text)
            .map(|text| Some(Via::Unlisted(text)))
            .map_err(CheckInFieldError::Via),
    }
}

/// Parses an optional PUT-replace signal report: `None` clears it, anything
/// else must pass [`parse_signal_report`] (which itself maps a blank to `None`).
/// Exists so the report resolves through the same `fn(Option<&str>)` shape as
/// name/location/grid/notes and can share [`resolve_replace`].
pub(crate) fn parse_edit_signal_report(
    submitted: Option<&str>,
) -> Result<Option<SignalReport>, CheckInFieldError> {
    match submitted {
        None => Ok(None),
        Some(raw) => parse_signal_report(raw).map_err(CheckInFieldError::SignalReport),
    }
}

/// Resolves one PUT-replace field against what is currently stored.
///
/// An ABSENT key keeps `stored`; an explicit `null` or a blank value clears;
/// any other value is parsed. Reading absent as "clear" was the field-wipe
/// defect — a partial body from the public participant surface erased every
/// field it did not mention. `stored` is `None` only when the entry could not
/// be folded, in which case the CAS in the repository refuses the edit anyway.
pub(crate) fn resolve_replace<T: Clone>(
    submitted: &Undefinable<String>,
    stored: Option<&T>,
    parse: fn(Option<&str>) -> Result<Option<T>, CheckInFieldError>,
) -> Result<Option<T>, CheckInFieldError> {
    match submitted {
        Undefinable::Missing => Ok(stored.cloned()),
        Undefinable::Null => parse(None),
        Undefinable::Value(value) => parse(Some(value)),
    }
}
