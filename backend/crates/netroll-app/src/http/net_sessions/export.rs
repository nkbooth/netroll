// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The session download, and the file name built from an untrusted title.

use std::collections::BTreeMap;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use netroll_domain::authz::Capability;
use netroll_domain::check_in::CheckInSource;
use netroll_domain::export;
use netroll_domain::fold::{SessionState, replay};
use serde::Deserialize;
use uuid::Uuid;

use super::reader::SessionReader;
use crate::http::AppQuery;
use crate::http::problem::ApiError;
use crate::middleware::consent::ConsentedAccount;
use crate::state::{AppState, IdentityState, LiveState, RuntimeState};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/net-sessions/{id}/export", get(export_session))
}

/// The `?format=` selector for the export download. An absent/unknown value is
/// a 400 (`ApiError::Validation`) at the handler, not a serde rejection, so the
/// message is a stable slug.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportQuery {
    #[serde(default)]
    format: Option<String>,
}

// The REASON below QUOTES the refusal string at `export_session`'s format
// match, and the coupling is invisible from either end: rewording that literal
// silently turns this argument into a citation of a string that no longer exists.
impl crate::http::QueryKeyPolicy for ExportQuery {
    const REASON: &'static str = "a dropped or misspelled ?format= is ALREADY a loud 400 (\"format must be csv or adif\"), \
         so the harm `deny_unknown_fields` guards against cannot occur here, and the attribute would REPLACE a \
         specific refusal with a generic one";
}

impl crate::http::LenientQuery for ExportQuery {}

/// `GET /api/net-sessions/{id}/export?format=csv|adif` — a SYNCHRONOUS file
/// download of the folded session. NCS/owner-only via `ExportSession`, through
/// [`SessionReader::authorize_session`] so 404-before-403 holds.
///
/// Built from the SAME fold `build_summary` uses, never hand-assembled from
/// projection columns. Pure generation lives in [`export`]; this handler does
/// only the I/O wiring. A file body is exempt from the JSON-envelope rules (as
/// the SPA and WS frames are); errors still return the normal problem+json.
///
/// The server does NOT gate on lifecycle: export is a faithful projection at any
/// point, and a closed-only gate would add an error surface nothing needs. The
/// FRONTEND surfaces the download link only once the session is closed.
async fn export_session(
    State(reader): State<SessionReader>,
    State(identity): State<IdentityState>,
    State(live): State<LiveState>,
    State(runtime): State<RuntimeState>,
    ConsentedAccount(current): ConsentedAccount,
    Path(session_id): Path<Uuid>,
    AppQuery(params): AppQuery<ExportQuery>,
) -> Result<Response, ApiError> {
    // NCS/owner-only, 404-before-403 preserved by the shared helper.
    let session = reader
        .authorize_session(session_id, current, Capability::ExportSession)
        .await?;

    // Reject an absent/unknown format before the (larger) fold read.
    let format = match params.format.as_deref() {
        Some("csv") => "csv",
        Some("adif") => "adif",
        _ => return Err(ApiError::validation("format must be csv or adif")),
    };

    // The fold is the single source of truth, exactly as the summary.
    let events = live.session_events.events_since(session_id, 0).await?;
    let folded = replay(&events, 0);

    // BOTH formats need the ways in: the CSV renders a check-in's `via` as a
    // label, the ADIF derives each check-in's own band, mode and propagation.
    // The FROZEN snapshot, NOT `live_connections`: each export resolves per
    // entry as at that entry's own seq, so a station worked before a
    // mid-session QSY keeps the frequency it was worked on.
    let snapshot = &session.definition_snapshot.connections;

    let (body, content_type, ext) = match format {
        "csv" => {
            let entering_ops = resolve_entering_operators(&identity, &folded).await?;
            (
                export::to_csv(&folded, &entering_ops, snapshot),
                "text/csv; charset=utf-8",
                "csv",
            )
        }
        // "adif" — the only remaining match arm (validated above).
        _ => {
            // CREATED_TIMESTAMP is the export instant; the pure generator takes it
            // as a parameter so it stays deterministic/testable.
            let now = runtime.clock.now_epoch_millis();
            (
                export::to_adif(&folded, snapshot, now),
                "text/plain; charset=utf-8",
                "adi",
            )
        }
    };

    let filename = export_filename(&session.definition_snapshot.title, &folded, ext);
    // The filename is ASCII-slugified (only `[a-z0-9-]` plus the date/ext), so no
    // CR/LF/quote/control character from the user-controlled title can ever reach
    // this HTTP header — header-injection safety is structural, not a filter.
    let disposition = format!("attachment; filename=\"{filename}\"");
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        body,
    )
        .into_response())
}

/// Resolves the distinct entering-operator callsigns for a folded roster. Only
/// STAFF entries carry a meaningful entering operator — a
/// `self` entry entered itself — so only their `added_by` ids are looked up. The
/// set is bounded (≤50 rows, few distinct operators), so a per-id lookup over the
/// distinct set is acceptable (YAGNI: no batch repo method). An id with no
/// claimed callsign is skipped (its CSV cell stays blank).
///
/// The operator id is PII redacted from PUBLIC surfaces, but this export
/// is NCS/owner-authorized, so surfacing the entering operator's callsign to the
/// owner is intended.
async fn resolve_entering_operators(
    identity: &IdentityState,
    folded: &SessionState,
) -> Result<BTreeMap<Uuid, String>, ApiError> {
    let mut distinct: Vec<Uuid> = Vec::new();
    for entry in &folded.roster {
        if entry.source == CheckInSource::Staff
            && let Some(id) = entry.added_by
            && !distinct.contains(&id)
        {
            distinct.push(id);
        }
    }
    let mut resolved = BTreeMap::new();
    for id in distinct {
        if let Some(account) = identity.accounts.find_by_id(id).await?
            && let Some(callsign) = account.callsign
        {
            resolved.insert(id, callsign);
        }
    }
    Ok(resolved)
}

/// Builds the download filename `<slug>-<yyyymmdd>.<ext>` from the net title and
/// the session date. The slug is ASCII-only (`[a-z0-9-]`),
/// which is what makes the surrounding `Content-Disposition` header injection-
/// safe; an empty slug falls back to `net-session`. The date is the session's
/// close (or start) instant in UTC; when neither is present the date segment is
/// omitted.
fn export_filename(title: &str, folded: &SessionState, ext: &str) -> String {
    let slug = slugify(title);
    let date = folded
        .closed_at
        .or(folded.started_at)
        .and_then(|ms| chrono::DateTime::from_timestamp_millis(ms as i64))
        .map(|dt| dt.format("%Y%m%d").to_string());
    match date {
        Some(date) => format!("{slug}-{date}.{ext}"),
        None => format!("{slug}.{ext}"),
    }
}

/// ASCII-slugifies a net title for use in a filename/HTTP header: keeps ASCII
/// alphanumerics (lowercased), collapses every other run to a single `-`, trims
/// trailing/leading `-`. Because the output alphabet is exactly `[a-z0-9-]`, any
/// CR/LF/quote/control character in the user-controlled title is dropped, making
/// the header structurally injection-proof. An empty result → `net-session`.
fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(c.to_ascii_lowercase());
            pending_dash = false;
        } else {
            pending_dash = true;
        }
    }
    if slug.is_empty() {
        "net-session".to_owned()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::{export_filename, slugify};
    use netroll_domain::fold::SessionState;

    // --- slugify / export_filename ------------------------------------------
    //
    // The export filename is interpolated directly into a `Content-Disposition`
    // header, so an adversarially-crafted net title is a header-injection surface.

    #[test]
    fn an_empty_title_falls_back_to_net_session() {
        assert_eq!(slugify(""), "net-session");
    }

    #[test]
    fn an_all_non_ascii_title_falls_back_to_net_session() {
        // No ASCII alphanumeric survives, so the slug would otherwise be empty —
        // the empty-slug fallback must still trigger for non-Latin titles.
        assert_eq!(slugify("こんにちは"), "net-session");
        assert_eq!(slugify("Привет"), "net-session");
    }

    #[test]
    fn a_punctuation_or_whitespace_only_title_falls_back_to_net_session() {
        assert_eq!(slugify("!!! ... ???"), "net-session");
        assert_eq!(slugify("   "), "net-session");
    }

    #[test]
    fn a_path_traversal_looking_title_has_no_slash_or_dot_in_the_slug() {
        // `/` and `.` are not ASCII alphanumeric, so they collapse to `-` like
        // any other separator — no path-traversal-shaped output is possible.
        assert_eq!(slugify("../../etc/passwd"), "etc-passwd");
    }

    #[test]
    fn a_title_carrying_header_injection_characters_is_neutralized() {
        // CR/LF/quote are exactly the characters that would let a title break out
        // of the `Content-Disposition` header's quoted filename; none survive.
        let slug = slugify("Sunday Net\r\nSet-Cookie: evil=1\"");
        assert!(!slug.contains(['\r', '\n', '"']));
        assert_eq!(slug, "sunday-net-set-cookie-evil-1");
    }

    #[test]
    fn export_filename_appends_the_date_when_present_and_omits_it_otherwise() {
        let mut state = SessionState::default();
        assert_eq!(
            export_filename("Sunday Net", &state, "csv"),
            "sunday-net.csv"
        );

        state.started_at = Some(0); // 1970-01-01T00:00:00Z
        assert_eq!(
            export_filename("Sunday Net", &state, "csv"),
            "sunday-net-19700101.csv"
        );
    }

    #[test]
    fn export_filename_falls_back_for_an_empty_or_non_ascii_title() {
        let state = SessionState::default();
        assert_eq!(export_filename("", &state, "adi"), "net-session.adi");
        assert_eq!(export_filename("日本語", &state, "adi"), "net-session.adi");
    }
}
