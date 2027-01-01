// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The request bounds every `/api` route and `/healthz` share: a deadline per
//! request and panic containment, both answering in problem+json.

use std::any::Any;
use std::time::Duration;

use axum::Router;
use axum::extract::{MatchedPath, Request, State};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use tower_http::catch_panic::CatchPanicLayer;

use super::problem::{ApiError, FaultRecord};

/// How long the server works on one request before it answers 503
/// `/errors/request-timeout` and drops the handler. Longer than the SPA's own
/// bound: this one protects the server, not the user's wait.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Wraps `router` in the request deadline, outside it the panic guard, so a
/// panic inside a timed request is still caught, and outermost the fault log,
/// so a panic's 500 is logged too.
pub(crate) fn with_request_bounds(router: Router, request_timeout: Duration) -> Router {
    router
        .layer(middleware::from_fn_with_state(
            request_timeout,
            answer_within,
        ))
        .layer(CatchPanicLayer::custom(answer_a_panic))
        .layer(middleware::from_fn(log_faults))
}

/// Logs one line for each 500 and storage 503 the stack below answered: its
/// class, the matched route and the method, never the request's data. Added
/// with `Router::layer`, so routing has already set the matched route.
async fn log_faults(request: Request, next: Next) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_owned());
    let method = request.method().clone();
    let response = next.run(request).await;
    if let Some(fault) = response.extensions().get::<FaultRecord>() {
        tracing::error!(
            route = route.as_deref(),
            method = %method,
            class = fault.class,
            sqlstate = fault.sqlstate.as_deref(),
            reason = fault.reason,
            "request failed"
        );
    }
    response
}

/// Runs the rest of the stack under the deadline. An upgrade's response comes
/// back before it, and the socket then runs in its own task, so a WebSocket is
/// never cut by it.
async fn answer_within(
    State(request_timeout): State<Duration>,
    request: Request,
    next: Next,
) -> Response {
    match tokio::time::timeout(request_timeout, next.run(request)).await {
        Ok(response) => response,
        Err(_elapsed) => ApiError::RequestTimeout.into_response(),
    }
}

/// The payload is dropped unread: it can carry request data, and the default
/// panic hook has already printed where the panic was.
fn answer_a_panic(_payload: Box<dyn Any + Send + 'static>) -> Response {
    ApiError::Panicked("handler panicked").into_response()
}
