// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Roster memory and the check-in autofill merge.

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::routing::get;
use netroll_domain::authz::Capability;
use netroll_domain::callsign::{Callsign, parse_callsign};
use netroll_domain::check_in::{EnrichmentSource, parse_location, parse_name};
use netroll_domain::ports::identity::AccountStore;
use netroll_domain::ports::live::RosterMemoryStore;
use netroll_domain::profile::parse_grid;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::reader::SessionReader;
use crate::http::AppQuery;
use crate::http::problem::ApiError;
use crate::lookup::{LookupOutcome, LookupService};
use crate::middleware::consent::ConsentedAccount;
use crate::state::{AppState, IdentityState, LiveState};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/net-sessions/{id}/roster-memory",
            get(get_roster_memory),
        )
        .route(
            "/api/net-sessions/{id}/check-in-autofill",
            get(get_check_in_autofill),
        )
}

/// The `?callsign=` query for the roster-memory lookup.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RosterMemoryQuery {
    #[serde(default)]
    callsign: String,
}

impl crate::http::QueryKeyPolicy for RosterMemoryQuery {
    const REASON: &'static str = "strictness would reverse a shipped design decision: a blank/invalid callsign is a silent \
         no-op, NEVER a 400, because the blur-prefill must not block the operator hot path. \
         The silent-empty outcome is a known gap that still needs its own decision";
}

impl crate::http::LenientQuery for RosterMemoryQuery {}

/// The roster-memory lookup response: the remembered station
/// IDENTITY — name/location only, both nullable. A miss is an empty shape
/// (`{ name: null, location: null }`), never an error — a best-effort prefill.
/// No operational field (report/staying/precedence/traffic/notes) is ever here.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RosterMemoryResponse {
    name: Option<String>,
    location: Option<String>,
}

/// The check-in autofill response: the roster-memory shape plus what the
/// lookup came to and where the answer came from, so the bar can tell "no such
/// station" from "could not ask" without a second request.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CheckInAutofillResponse {
    name: Option<String>,
    location: Option<String>,
    outcome: AutofillOutcome,
    /// The [`EnrichmentSource`] token, the one vocabulary the enrichment log
    /// shares; `None` when nothing merged.
    source: Option<&'static str>,
}

/// What the merged autofill came to. `Found` whenever any source supplied a
/// field, so a profile answer is `Found` even while the callbook is down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum AutofillOutcome {
    Found,
    NotFound,
    Unavailable,
}

/// One source's raw name/location/grid contribution to the check-in autofill
/// merge. All three sources — the callsign owner's NetRoll profile, this net's
/// roster-memory, and the external callbook — are normalized to this uniform
/// `Option<String>` shape so the per-field precedence resolution is branch-free
/// and every candidate crosses the same check-in validation boundary. Every
/// field is `Option` because any source may supply some, all, or none;
/// `source` is `None` only for an empty candidate. Roster memory has no grid
/// column, so its candidate's `grid` is always `None`.
#[derive(Debug, Default)]
struct AutofillCandidate {
    name: Option<String>,
    location: Option<String>,
    grid: Option<String>,
    source: Option<EnrichmentSource>,
}

/// The merged autofill: each field from its own precedence chain, and the
/// source of the name, else of the location, else of the grid. The preview
/// `GET` returns the name and location; the late enrichment appends all three.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MergedAutofill {
    pub(crate) name: Option<String>,
    pub(crate) location: Option<String>,
    pub(crate) grid: Option<String>,
    name_source: Option<EnrichmentSource>,
    location_source: Option<EnrichmentSource>,
    grid_source: Option<EnrichmentSource>,
}

impl MergedAutofill {
    /// The source of the name, else of the location: the preview shows only
    /// those two, so a grid's source would name something the bar never saw.
    pub(crate) fn preview_source(&self) -> Option<EnrichmentSource> {
        self.source_of(true, true, false)
    }

    /// The same precedence over only the fields named, so the enrichment can
    /// say where what it fills came from rather than where a value the entry
    /// already held did.
    pub(crate) fn source_of(
        &self,
        name: bool,
        location: bool,
        grid: bool,
    ) -> Option<EnrichmentSource> {
        name.then_some(self.name_source)
            .flatten()
            .or(location.then_some(self.location_source).flatten())
            .or(grid.then_some(self.grid_source).flatten())
    }

    /// The outcome the response reports: a merged field is `Found` whatever
    /// supplied it; otherwise `Unavailable` only when the callbook could not
    /// be asked, and `NotFound` for everything else, a callbook record whose
    /// every field failed the check-in boundary included.
    fn outcome(&self, callbook: &LookupOutcome) -> AutofillOutcome {
        if self.name.is_some() || self.location.is_some() {
            return AutofillOutcome::Found;
        }
        match callbook {
            LookupOutcome::Unavailable => AutofillOutcome::Unavailable,
            LookupOutcome::Found(_) | LookupOutcome::NotFound => AutofillOutcome::NotFound,
        }
    }
}

/// Merges the three prefill sources into the best-effort `(name, location,
/// grid)` a check-in autofill resolves, applying the precedence rule
/// independently to each field: **profile > roster-memory > callbook**. (The magic bar saves the
/// merged answer unchanged; an operator corrects it afterwards in the detail
/// modal.) Every candidate is re-validated through the
/// check-in boundary grammar and anything that fails is dropped — the callbook
/// is untrusted external text, and the profile/roster values were validated
/// against a different grammar, so a single uniform boundary guarantees only a
/// legal check-in value is ever returned. Pure — no DB, no egress — so the
/// precedence policy lives in one unit-testable place.
fn merge_check_in_autofill(
    profile: AutofillCandidate,
    roster: AutofillCandidate,
    callbook: AutofillCandidate,
) -> MergedAutofill {
    let name = first_valid_candidate(
        [
            (profile.name, profile.source),
            (roster.name, roster.source),
            (callbook.name, callbook.source),
        ],
        parse_name,
    );
    let location = first_valid_candidate(
        [
            (profile.location, profile.source),
            (roster.location, roster.source),
            (callbook.location, callbook.source),
        ],
        parse_location,
    );
    // `parse_grid` has no blank arm of its own: blank is an `Err(Empty)`, which
    // the adapter folds into the same fall-through a failed candidate takes.
    let grid = first_valid_candidate(
        [
            (profile.grid, profile.source),
            (roster.grid, roster.source),
            (callbook.grid, callbook.source),
        ],
        |raw| parse_grid(raw).map(Some),
    );
    let (name, name_source) = name.unzip();
    let (location, location_source) = location.unzip();
    let (grid, grid_source) = grid.unzip();
    MergedAutofill {
        name,
        location,
        grid,
        name_source: name_source.flatten(),
        location_source: location_source.flatten(),
        grid_source: grid_source.flatten(),
    }
}

/// Returns the first candidate (in precedence order) that parses to a non-blank
/// value through the check-in boundary `parse`, with its source, or `None` if
/// none do. A `None` candidate is skipped; a candidate that is blank-after-trim
/// (`Ok(None)`) or fails validation (`Err`) falls through to the next — so an
/// untrusted or empty higher-precedence value never blocks a valid lower one.
fn first_valid_candidate<T: core::fmt::Display, E>(
    candidates: [(Option<String>, Option<EnrichmentSource>); 3],
    parse: impl Fn(&str) -> Result<Option<T>, E>,
) -> Option<(String, Option<EnrichmentSource>)> {
    candidates.into_iter().find_map(|(raw, source)| {
        let raw = raw?;
        match parse(&raw) {
            Ok(Some(valid)) => Some((valid.to_string(), source)),
            Ok(None) | Err(_) => None,
        }
    })
}

/// `GET /api/net-sessions/{id}/roster-memory?callsign=<call>` — the staff-gated,
/// definition-scoped roster-memory prefill for a returning station. The console
/// reads the merged check-in autofill instead, which includes this source.
/// Requires `LogCheckIn`, preserving 404-before-403.
///
/// `definition_id` is derived SERVER-SIDE from the resolved session, so a caller
/// can never read another definition's memory. A blank/invalid callsign is a
/// silent no-op returning the empty shape, never a 400: a prefill must not
/// block the operator hot path. A miss returns the empty shape too. Logs ids
/// only — never name/location.
async fn get_roster_memory(
    State(reader): State<SessionReader>,
    State(live): State<LiveState>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppQuery(params): AppQuery<RosterMemoryQuery>,
) -> Result<Json<RosterMemoryResponse>, ApiError> {
    let (session, _role) = reader
        .authorize_session_role(session_id, current, Capability::LogCheckIn)
        .await?;

    let callsign = match parse_callsign(&params.callsign) {
        Ok(callsign) => callsign,
        // A blank/invalid callsign is not an error here — the prefill is
        // best-effort and must never block the hot path.
        Err(_) => {
            return Ok(Json(RosterMemoryResponse {
                name: None,
                location: None,
            }));
        }
    };

    let remembered = live
        .roster_memory
        .lookup(session.definition_id, callsign.as_str())
        .await?;
    let (name, location) = match remembered {
        Some(entry) => (entry.name, entry.location),
        None => (None, None),
    };
    Ok(Json(RosterMemoryResponse { name, location }))
}

/// Resolves the three prefill sources for `callsign` and merges them: the ONE
/// merge the autofill preview answers with and the late enrichment appends, so
/// the two can never disagree about precedence or validation.
///
/// Two identities: the callbook lookup keys on the ACTING account to resolve
/// THEIR QRZ subscription and spend THEIR lookup budget, while the profile
/// override keys on the CALLSIGN'S OWNER account via `find_by_callsign`,
/// skipping a soft-deleted owner. A genuine DB-read error on the profile or
/// roster source degrades that source to absent (logged id-only, never
/// name/location); the callbook never errors.
pub(crate) async fn resolve_check_in_autofill(
    accounts: &(dyn AccountStore + Send + Sync),
    roster_memory: &(dyn RosterMemoryStore + Send + Sync),
    lookups: &LookupService,
    acting_account_id: Uuid,
    definition_id: Uuid,
    callsign: &Callsign,
) -> (MergedAutofill, LookupOutcome) {
    // Profile: the CALLSIGN OWNER's self-asserted identity. A genuine DB
    // error degrades to "no profile" rather than failing the autofill.
    let profile = match accounts.find_by_callsign(callsign.as_str()).await {
        Ok(Some(account)) if account.deleted_at_millis.is_none() => AutofillCandidate {
            name: account.display_name,
            location: account.location,
            grid: account.grid,
            source: Some(EnrichmentSource::Profile),
        },
        Ok(_) => AutofillCandidate::default(),
        Err(error) => {
            tracing::warn!(
                account_id = %acting_account_id,
                class = error.class().as_str(),
                sqlstate = error.sqlstate(),
                "check-in autofill: profile read failed"
            );
            AutofillCandidate::default()
        }
    };

    // Roster-memory: THIS net's last-logged identity for the callsign.
    let roster = match roster_memory.lookup(definition_id, callsign.as_str()).await {
        Ok(Some(remembered)) => AutofillCandidate {
            name: remembered.name,
            location: remembered.location,
            grid: None,
            source: Some(EnrichmentSource::RosterMemory),
        },
        Ok(None) => AutofillCandidate::default(),
        Err(error) => {
            tracing::warn!(
                account_id = %acting_account_id,
                class = error.class().as_str(),
                sqlstate = error.sqlstate(),
                "check-in autofill: roster-memory read failed"
            );
            AutofillCandidate::default()
        }
    };

    // Callbook: keyed on the ACTING operator's account so it resolves THEIR QRZ
    // subscription. Never errors; a miss and a failure stay distinguishable.
    let lookup = lookups
        .lookup_outcome(acting_account_id, callsign.as_str())
        .await;
    let callbook = match &lookup {
        LookupOutcome::Found(record) => AutofillCandidate {
            name: record.name.clone(),
            location: record.location.clone(),
            grid: record.grid.clone(),
            source: Some(record.source.into()),
        },
        LookupOutcome::NotFound | LookupOutcome::Unavailable => AutofillCandidate::default(),
    };

    (merge_check_in_autofill(profile, roster, callbook), lookup)
}

/// `GET /api/net-sessions/{id}/check-in-autofill?callsign=<call>` — the merged,
/// server-side, best-effort check-in prefill. It resolves the three prefill
/// sources and merges them per-field by [`merge_check_in_autofill`]'s
/// precedence rule (profile > roster-memory > callbook), returning the
/// roster-memory endpoint's `{ name, location }` plus `outcome` (found, not
/// found, or unavailable when the callbook could not be asked) and `source`.
/// The magic bar calls it while a callsign is typed and shows the answer in its
/// top option; a commit never waits for it, so autofill speeds logging but
/// NEVER blocks it.
///
/// Merging server-side is deliberate: the callbook lookup resolves the ACTING
/// operator's stored QRZ credentials (which must never reach the client), and
/// one place, [`resolve_check_in_autofill`], owns the precedence rule for this
/// preview and for the enrichment that fills the entry after the save. The
/// merged grid is resolved but not returned: the bar saves only what the
/// preview showed, and the grid reaches the entry through the enrichment.
///
/// Best-effort throughout: staff-gated (`LogCheckIn`; Participant → 403, missing
/// session → 404, unauthenticated → 401 via
/// [`SessionReader::authorize_session_role`]); a
/// blank/invalid callsign or a total miss is a `200` with `not-found`, never a
/// 400/404. Every merged candidate is re-validated at the check-in boundary, so
/// a hostile callbook string can never reach the response.
async fn get_check_in_autofill(
    State(reader): State<SessionReader>,
    State(identity): State<IdentityState>,
    State(live): State<LiveState>,
    State(lookups): State<LookupService>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppQuery(params): AppQuery<RosterMemoryQuery>,
) -> Result<Json<CheckInAutofillResponse>, ApiError> {
    let (session, _role) = reader
        .authorize_session_role(session_id, current, Capability::LogCheckIn)
        .await?;

    let callsign = match parse_callsign(&params.callsign) {
        Ok(callsign) => callsign,
        // A blank/invalid callsign is not an error — the prefill is best-effort
        // and must never block the hot path (mirrors `get_roster_memory`).
        Err(_) => {
            return Ok(Json(CheckInAutofillResponse {
                name: None,
                location: None,
                outcome: AutofillOutcome::NotFound,
                source: None,
            }));
        }
    };

    let (merged, lookup) = resolve_check_in_autofill(
        identity.accounts.as_ref(),
        live.roster_memory.as_ref(),
        &lookups,
        current.account_id,
        session.definition_id,
        &callsign,
    )
    .await;
    let outcome = merged.outcome(&lookup);
    let source = merged.preview_source().map(EnrichmentSource::as_str);
    Ok(Json(CheckInAutofillResponse {
        name: merged.name,
        location: merged.location,
        outcome,
        source,
    }))
}

#[cfg(test)]
mod tests {
    use super::{AutofillCandidate, AutofillOutcome, MergedAutofill, merge_check_in_autofill};
    use crate::lookup::LookupOutcome;
    use netroll_domain::check_in::EnrichmentSource;

    // --- check-in autofill merge --------------------------------------------
    //
    // The precedence rule (per field, highest wins): profile > roster-memory >
    // callbook. The merge ranks the three source candidates and reports the
    // source of the name, else of the location. Every candidate
    // is re-validated through the check-in boundary grammar; anything that fails
    // is dropped and the merge falls through.

    fn candidate(name: Option<&str>, location: Option<&str>) -> AutofillCandidate {
        AutofillCandidate {
            name: name.map(str::to_owned),
            location: location.map(str::to_owned),
            grid: None,
            source: None,
        }
    }

    fn sourced(
        source: EnrichmentSource,
        name: Option<&str>,
        location: Option<&str>,
    ) -> AutofillCandidate {
        AutofillCandidate {
            source: Some(source),
            ..candidate(name, location)
        }
    }

    #[test]
    fn profile_only_supplies_both_fields() {
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            candidate(Some("Fred"), Some("Scottsdale, AZ")),
            AutofillCandidate::default(),
            AutofillCandidate::default(),
        );
        assert_eq!(name.as_deref(), Some("Fred"));
        assert_eq!(location.as_deref(), Some("Scottsdale, AZ"));
    }

    #[test]
    fn roster_only_supplies_both_fields() {
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            AutofillCandidate::default(),
            candidate(Some("Maria"), Some("Hartford, CT")),
            AutofillCandidate::default(),
        );
        assert_eq!(name.as_deref(), Some("Maria"));
        assert_eq!(location.as_deref(), Some("Hartford, CT"));
    }

    #[test]
    fn callbook_only_supplies_both_fields() {
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            AutofillCandidate::default(),
            AutofillCandidate::default(),
            candidate(Some("Ham Call"), Some("Newington, CT")),
        );
        assert_eq!(name.as_deref(), Some("Ham Call"));
        assert_eq!(location.as_deref(), Some("Newington, CT"));
    }

    #[test]
    fn profile_beats_callbook_on_both_fields() {
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            candidate(Some("Profile Name"), Some("Profile Loc")),
            AutofillCandidate::default(),
            candidate(Some("Callbook Name"), Some("Callbook Loc")),
        );
        assert_eq!(name.as_deref(), Some("Profile Name"));
        assert_eq!(location.as_deref(), Some("Profile Loc"));
    }

    #[test]
    fn roster_beats_callbook_on_both_fields() {
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            AutofillCandidate::default(),
            candidate(Some("Roster Name"), Some("Roster Loc")),
            candidate(Some("Callbook Name"), Some("Callbook Loc")),
        );
        assert_eq!(name.as_deref(), Some("Roster Name"));
        assert_eq!(location.as_deref(), Some("Roster Loc"));
    }

    #[test]
    fn profile_beats_roster_on_both_fields() {
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            candidate(Some("Profile Name"), Some("Profile Loc")),
            candidate(Some("Roster Name"), Some("Roster Loc")),
            AutofillCandidate::default(),
        );
        assert_eq!(name.as_deref(), Some("Profile Name"));
        assert_eq!(location.as_deref(), Some("Profile Loc"));
    }

    #[test]
    fn all_three_present_resolves_to_profile() {
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            candidate(Some("Profile Name"), Some("Profile Loc")),
            candidate(Some("Roster Name"), Some("Roster Loc")),
            candidate(Some("Callbook Name"), Some("Callbook Loc")),
        );
        assert_eq!(name.as_deref(), Some("Profile Name"));
        assert_eq!(location.as_deref(), Some("Profile Loc"));
    }

    #[test]
    fn fields_resolve_independently_across_sources() {
        // Profile supplies only the name; roster supplies only the location.
        // Each field resolves on its own precedence chain.
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            candidate(Some("Profile Name"), None),
            candidate(None, Some("Roster Loc")),
            candidate(Some("Callbook Name"), Some("Callbook Loc")),
        );
        assert_eq!(name.as_deref(), Some("Profile Name"));
        assert_eq!(location.as_deref(), Some("Roster Loc"));
    }

    #[test]
    fn a_blank_higher_candidate_is_skipped_for_the_next_source() {
        // A whitespace-only profile name is blank-after-trim (Ok(None)) → the
        // merge falls through to the roster name rather than emitting a blank.
        let MergedAutofill { name, .. } = merge_check_in_autofill(
            candidate(Some("   "), None),
            candidate(Some("Roster Name"), None),
            AutofillCandidate::default(),
        );
        assert_eq!(name.as_deref(), Some("Roster Name"));
    }

    #[test]
    fn an_over_length_callbook_value_is_dropped_not_returned() {
        // An untrusted callbook string that fails the check-in grammar
        // (here, over the 64-char name bound) is dropped; with no other source
        // the field is null — the invalid string never reaches the response.
        let over_long = "A".repeat(65);
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            AutofillCandidate::default(),
            AutofillCandidate::default(),
            candidate(Some(&over_long), Some("Valid City")),
        );
        assert!(
            name.is_none(),
            "the over-length name is dropped, not returned"
        );
        assert_eq!(
            location.as_deref(),
            Some("Valid City"),
            "a sibling valid field still resolves"
        );
    }

    #[test]
    fn an_over_length_location_is_dropped_not_returned() {
        // Location's own bound (128 chars, `MAX_LOCATION_CHARS`) — the name
        // bound (64) has its own case above; this mirrors it for location so both
        // fields' boundary-drop behavior is directly exercised, not just implied.
        let over_long = "A".repeat(129);
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            AutofillCandidate::default(),
            AutofillCandidate::default(),
            candidate(Some("Valid Name"), Some(&over_long)),
        );
        assert_eq!(
            name.as_deref(),
            Some("Valid Name"),
            "a sibling valid field still resolves"
        );
        assert!(
            location.is_none(),
            "the over-length location is dropped, not returned"
        );
    }

    #[test]
    fn an_invalid_higher_candidate_falls_through_to_a_valid_lower_one() {
        // Fall-through: a profile name that fails validation (control char)
        // is dropped, and the merge continues to the next source.
        let MergedAutofill { name, .. } = merge_check_in_autofill(
            candidate(Some("bad\u{0007}name"), None),
            candidate(Some("Roster Name"), None),
            AutofillCandidate::default(),
        );
        assert_eq!(name.as_deref(), Some("Roster Name"));
    }

    #[test]
    fn the_source_is_the_names_source_even_when_another_supplied_the_location() {
        let merged = merge_check_in_autofill(
            AutofillCandidate::default(),
            sourced(EnrichmentSource::RosterMemory, None, Some("Roster Loc")),
            sourced(EnrichmentSource::Qrz, Some("Callbook Name"), None),
        );
        assert_eq!(
            merged.source_of(true, true, true),
            Some(EnrichmentSource::Qrz)
        );
    }

    #[test]
    fn with_no_name_the_source_is_the_locations_source() {
        let merged = merge_check_in_autofill(
            AutofillCandidate::default(),
            sourced(EnrichmentSource::RosterMemory, None, Some("Roster Loc")),
            AutofillCandidate::default(),
        );
        assert_eq!(
            merged.source_of(true, true, true),
            Some(EnrichmentSource::RosterMemory)
        );
    }

    #[test]
    fn a_dropped_candidate_lends_no_source() {
        // The profile name fails validation, so the source is whoever's name won.
        let merged = merge_check_in_autofill(
            sourced(EnrichmentSource::Profile, Some("bad\u{0007}name"), None),
            sourced(EnrichmentSource::RosterMemory, Some("Roster Name"), None),
            AutofillCandidate::default(),
        );
        assert_eq!(
            merged.source_of(true, true, true),
            Some(EnrichmentSource::RosterMemory)
        );
    }

    #[test]
    fn a_merged_field_is_found_even_when_the_callbook_was_unavailable() {
        let merged = merge_check_in_autofill(
            sourced(EnrichmentSource::Profile, Some("Fred"), None),
            AutofillCandidate::default(),
            AutofillCandidate::default(),
        );
        assert_eq!(
            merged.outcome(&LookupOutcome::Unavailable),
            AutofillOutcome::Found
        );
    }

    #[test]
    fn with_nothing_merged_the_callbooks_outcome_decides() {
        let empty = merge_check_in_autofill(
            AutofillCandidate::default(),
            AutofillCandidate::default(),
            AutofillCandidate::default(),
        );
        assert_eq!(
            empty.outcome(&LookupOutcome::Unavailable),
            AutofillOutcome::Unavailable
        );
        assert_eq!(
            empty.outcome(&LookupOutcome::NotFound),
            AutofillOutcome::NotFound
        );
        assert_eq!(empty.preview_source(), None);
    }

    fn with_grid(candidate: AutofillCandidate, grid: &str) -> AutofillCandidate {
        AutofillCandidate {
            grid: Some(grid.to_owned()),
            ..candidate
        }
    }

    #[test]
    fn the_grid_follows_the_same_precedence_profile_over_callbook() {
        let merged = merge_check_in_autofill(
            with_grid(sourced(EnrichmentSource::Profile, None, None), "FN31pr"),
            AutofillCandidate::default(),
            with_grid(sourced(EnrichmentSource::Qrz, None, None), "DM32af"),
        );
        assert_eq!(merged.grid.as_deref(), Some("FN31pr"));
    }

    #[test]
    fn a_grid_that_fails_parse_grid_is_dropped_and_the_merge_falls_through() {
        let merged = merge_check_in_autofill(
            with_grid(sourced(EnrichmentSource::Profile, None, None), "FN3"),
            AutofillCandidate::default(),
            with_grid(sourced(EnrichmentSource::Qrz, None, None), "DM32af"),
        );
        assert_eq!(merged.grid.as_deref(), Some("DM32af"));
    }

    #[test]
    fn a_blank_grid_is_skipped_and_a_valid_one_is_canonicalised() {
        let merged = merge_check_in_autofill(
            with_grid(sourced(EnrichmentSource::Profile, None, None), "   "),
            AutofillCandidate::default(),
            with_grid(sourced(EnrichmentSource::Hamcall, None, None), "dm32AF"),
        );
        assert_eq!(merged.grid.as_deref(), Some("DM32af"));
    }

    #[test]
    fn with_no_name_or_location_the_source_is_the_grids_source() {
        let merged = merge_check_in_autofill(
            AutofillCandidate::default(),
            AutofillCandidate::default(),
            with_grid(sourced(EnrichmentSource::Qrz, None, None), "DM32af"),
        );
        assert_eq!(
            merged.source_of(true, true, true),
            Some(EnrichmentSource::Qrz)
        );
        assert_eq!(merged.name, None);
        assert_eq!(merged.location, None);
    }

    #[test]
    fn the_source_is_the_names_source_even_when_only_the_grid_came_from_elsewhere() {
        let merged = merge_check_in_autofill(
            with_grid(sourced(EnrichmentSource::Profile, None, None), "FN31"),
            AutofillCandidate::default(),
            sourced(EnrichmentSource::Qrz, Some("Callbook Name"), None),
        );
        assert_eq!(
            merged.source_of(true, true, true),
            Some(EnrichmentSource::Qrz)
        );
        assert_eq!(merged.grid.as_deref(), Some("FN31"));
    }

    #[test]
    fn no_source_present_yields_no_autofill() {
        let MergedAutofill { name, location, .. } = merge_check_in_autofill(
            AutofillCandidate::default(),
            AutofillCandidate::default(),
            AutofillCandidate::default(),
        );
        assert!(name.is_none());
        assert!(location.is_none());
    }
}
