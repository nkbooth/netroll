// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The body and query extractors every handler reads through, so that a refusal
//! keeps the problem+json contract.

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
// `Query` is denied project-wide by `clippy.toml`; this is the only place the
// denied type enters the crate, behind the `AppQuery`/`AppStrictQuery` wrappers.
// `expect`, not `allow`: if `clippy.toml` goes missing or stops being
// discovered, the lint stops firing and this becomes an
// `unfulfilled_lint_expectations` build failure instead of silence.
#[expect(clippy::disallowed_types)]
use axum::extract::Query;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use serde::Deserialize;

use super::problem::{self, ApiError};

/// `axum::Json` whose rejections (malformed body, missing fields, wrong
/// content type) keep the problem+json contract instead of axum's built-in
/// plain responses.
pub(super) struct AppJson<T>(pub(super) T);

impl<S, T> FromRequest<S> for AppJson<T>
where
    Json<T>: FromRequest<S, Rejection = JsonRejection>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiError::from(rejection)),
        }
    }
}

// The query-key classification, as a compile-time fact.

/// The recorded reason a query type sits on the strict or the lenient side of
/// the query-key rule.
///
/// Implemented for every type an [`AppQuery`] or [`AppStrictQuery`] handler
/// argument reads, together with exactly one of [`StrictQuery`] or
/// [`LenientQuery`]. Both extractors bound their [`FromRequestParts`] impls on
/// the matching marker, so a query type read through either extractor that
/// carries no classification — or whose extractor disagrees with the one it
/// carries — does not compile, in any file and in whatever shape the handler
/// argument is written.
///
/// The qualifier is load-bearing and measured, not assumed: a handler that
/// reads the query string off the `Uri` itself is an unclassified query-reading
/// route and compiles clean. Nothing here reaches it. What covers it in
/// practice is `clippy.toml`, which denies the raw axum extractors so the
/// wrappers are the only path an author takes.
///
/// This replaces a text-parsing guard rather than adding to one. Reading Rust
/// as text has now been defeated four times by a shape its author had not
/// anticipated — two more here (a call site below an item-level `#[cfg(test)]`,
/// and a non-destructured argument) on top of two earlier ones — and no shape
/// can beat the compiler. The text register survives as a tripwire over the
/// call-site count and over whether `#[serde(deny_unknown_fields)]` agrees
/// with the extractor, never as the detector of the classification.
pub(crate) trait QueryKeyPolicy {
    /// Why this query type sits on the side it does.
    ///
    /// Never read at run time. A trait item rather than a doc comment so that
    /// writing the classification REQUIRES writing the reason: the next author
    /// should read a rule instead of guessing one.
    const REASON: &'static str;

    /// Compile-time proof that [`Self::REASON`] is not the empty string.
    ///
    /// A defaulted associated const, so no impl has to remember to write it —
    /// the hole a per-impl `const _` assertion would leave open. It is evaluated
    /// wherever it is NAMED, and [`assert_reason_recorded`] names it inside both
    /// extractors, so it covers exactly the classified types a route reads.
    ///
    /// Measured: an empty `REASON` on a real query type once compiled with zero
    /// errors and zero warnings, because the only non-emptiness assertion here
    /// reached the two probe types alone. Nothing reads `REASON` at run time, so
    /// without this the trait forced a syntactic act and not a reason.
    const NON_EMPTY_REASON: () = assert!(
        !Self::REASON.is_empty(),
        "a query type's `QueryKeyPolicy::REASON` is empty: the classification was written \
         without the reason the trait exists to record"
    );
}

/// Forces [`QueryKeyPolicy::NON_EMPTY_REASON`] to be evaluated for `T`.
///
/// Called from both extractors' `from_request_parts`, which is what makes the
/// assertion cover every classified type reached through either extractor rather
/// than only the types that happen to be named in a `const` block. The failure
/// is a const-evaluation error at the point `T` is monomorphised, i.e. at the
/// route registration that reads it.
fn assert_reason_recorded<T: QueryKeyPolicy>() {
    T::NON_EMPTY_REASON
}

/// A query type whose routes **refuse** an unrecognised query key with a 400
/// `application/problem+json` carrying `/errors/validation`.
///
/// The refusal itself comes from `#[serde(deny_unknown_fields)]` on the type;
/// this marker is what makes [`AppStrictQuery`] legal for it, and what makes
/// [`AppQuery`] illegal.
///
/// The failure is hard but the message is poor, and that is measured rather
/// than assumed. At a route registration the bound is reached through axum's
/// `Handler`, so rustc reports only an unsatisfied `Handler` bound at the
/// `.route(…)` line and the `on_unimplemented` note below does NOT surface. It
/// does surface wherever the bound is named directly. The note is carried
/// anyway, because the alternative is a hard compile failure with nothing to
/// read. `#[axum::debug_handler]` would name the failing argument, but it needs
/// axum's `macros` feature, which this crate does not enable.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not classified as a STRICT query type, so `AppStrictQuery` cannot read it",
    label = "unclassified, or classified lenient",
    note = "a read is FILTERED when a silently-dropped key changes the MEANING of the answer. Implement `QueryKeyPolicy` (with the reason in `REASON`) plus `StrictQuery` for a filtered read or `LenientQuery` for a public/unfiltered one, and give the type `#[serde(deny_unknown_fields)]` iff it is strict"
)]
pub(crate) trait StrictQuery: QueryKeyPolicy {}

/// A query type whose routes **ignore** an unrecognised query key, answering as
/// they would with the key absent.
///
/// This marker makes [`AppQuery`] legal for the type and [`AppStrictQuery`]
/// illegal. It also closes the hazard of reusing
/// [`PageQuery`](crate::http::admin::PageQuery): it is
/// `pub(super)` with a doc comment inviting reuse and is [`StrictQuery`], so a
/// genuinely unfiltered paged read reusing it cannot quietly inherit a
/// strictness nobody chose — `AppQuery<PageQuery>` fails to compile.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not classified as a LENIENT query type, so `AppQuery` cannot read it",
    label = "unclassified, or classified strict",
    note = "a read is FILTERED when a silently-dropped key changes the MEANING of the answer. Implement `QueryKeyPolicy` (with the reason in `REASON`) plus `LenientQuery` for a public/unfiltered read or `StrictQuery` for a filtered one, and give the type `#[serde(deny_unknown_fields)]` iff it is strict"
)]
pub(crate) trait LenientQuery: QueryKeyPolicy {}

/// `axum::Query` whose rejections (a non-numeric `?limit=abc`, a repeated
/// single-valued key, a wrong-typed value) keep the problem+json contract
/// instead of axum's built-in plain-text responses.
///
/// Deliberately [`FromRequestParts`] and NOT [`FromRequest`] like [`AppJson`]:
/// a query string is read off the URI, so this extractor must not consume the
/// request body. A `FromRequest` version would compile against today's handlers
/// — every query-reading route is a body-less GET — and then break the first
/// time one of them grows a body, because a body-consuming extractor has to be
/// the last handler argument and excludes every sibling.
///
/// `pub(crate)` rather than `pub(super)`, unlike [`AppJson`], because
/// [`crate::ws`]'s two upgrade handlers also read `?since=` and are not
/// descendants of [`crate::http`].
pub(crate) struct AppQuery<T>(pub(crate) T);

#[expect(clippy::disallowed_types)]
impl<S, T> FromRequestParts<S> for AppQuery<T>
where
    T: LenientQuery,
    Query<T>: FromRequestParts<S, Rejection = QueryRejection>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        assert_reason_recorded::<T>();
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiError::from(rejection)),
        }
    }
}

/// [`AppQuery`] for a FILTERED read: an unrecognised query parameter is refused
/// rather than silently dropped.
///
/// A read is filtered when a silently-dropped key changes the MEANING of the
/// answer — the audit log, the abuse-report queue, admin search, check-in
/// history. Public unfiltered reads stay on [`AppQuery`].
///
/// The strictness lives in two places on purpose, and this type is the half
/// visible where the choice is made. `#[serde(deny_unknown_fields)]` on the
/// struct is what refuses the key; this extractor declares in the handler
/// signature that the route intends it. Otherwise strictness would be readable
/// only from a struct definition hundreds of lines away.
/// `tests/query_key_strictness.rs` reds if the attribute and the extractor
/// disagree in either direction.
pub(crate) struct AppStrictQuery<T>(pub(crate) T);

#[expect(clippy::disallowed_types)]
impl<S, T> FromRequestParts<S> for AppStrictQuery<T>
where
    T: StrictQuery,
    Query<T>: FromRequestParts<S, Rejection = QueryRejection>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        assert_reason_recorded::<T>();
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(value)) => Ok(Self(value)),
            Err(rejection) => Err(problem::strict_query_rejection(rejection)),
        }
    }
}

/// Both extractors MUST be [`FromRequestParts`], and whether the compiler
/// notices a `FromRequest` version depends on how it is written — for one of
/// them, on nothing more than how handler signatures happen to be ordered. Do
/// not plan against "the build will catch it".
///
/// A naive copy of [`AppJson`]'s shape is unsatisfiable, because `Query`
/// implements `FromRequest` only through axum's `ViaParts` blanket impl, so it
/// reds every route registration. A WELL-FORMED `FromRequest` impl compiles,
/// because a body-consuming extractor is legal, and reds only the registrations
/// where the extractor is not the last handler argument — so on the day every
/// query-reading handler happens to take it last, that branch goes silent and
/// the extractor quietly forbids any sibling body extractor from then on.
///
/// This assertion is the detector that does NOT depend on argument order: it
/// reds at the definition site, naming the trait, whatever the handlers look
/// like. For [`AppStrictQuery`] it has been measured to be the ONLY one.
const _: fn() = || {
    fn assert_from_request_parts<T: FromRequestParts<()>>() {}
    assert_from_request_parts::<AppQuery<LenientProbeQuery>>();
    assert_from_request_parts::<AppStrictQuery<StrictProbeQuery>>();
};

/// Stand-in query types for the assertion above, one per side.
///
/// A `HashMap<String, String>` cannot stand here: each extractor demands the
/// matching classification, and a classification for `HashMap` would be a lie.
/// Every real query type is private to its own module, so the assertion needs
/// its own pair. Neither probe reaches a route.
#[derive(Deserialize)]
struct LenientProbeQuery {}

impl QueryKeyPolicy for LenientProbeQuery {
    const REASON: &'static str =
        "not a route: the lenient half of the FromRequestParts assertion above";
}

impl LenientQuery for LenientProbeQuery {}

/// The strict half of the pair. It carries the attribute for the same reason
/// every real [`StrictQuery`] does: the marker declares the intent, the
/// attribute performs it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrictProbeQuery {}

impl QueryKeyPolicy for StrictProbeQuery {
    const REASON: &'static str =
        "not a route: the strict half of the FromRequestParts assertion above";
}

impl StrictQuery for StrictProbeQuery {}

/// The two PROBE types' reasons, specifically: neither probe reaches a route,
/// so [`QueryKeyPolicy::NON_EMPTY_REASON`] is never monomorphised for them and
/// this is the only thing that checks them. The general statement lives on
/// `NON_EMPTY_REASON`, which the extractors name.
const _: () = {
    assert!(!LenientProbeQuery::REASON.is_empty());
    assert!(!StrictProbeQuery::REASON.is_empty());
};
