// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Graceful shutdown: a stop signal ends the accept loop, every live socket
//! closes with `1001 Going Away`, in-flight writes and delivery attempts finish,
//! and the whole drain is bounded under the container runtime's stop timeout.

use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tokio_util::task::task_tracker::TrackedFuture;

/// The production drain budget, measured from the signal. Podman and compose
/// both SIGKILL ten seconds after SIGTERM; the remaining two are for exit.
pub const DRAIN: Duration = Duration::from_secs(8);

/// The reason text on every `1001` close frame. Wire-visible and documented in
/// the WebSocket protocol reference; the client reconnects on the code alone.
pub const GOING_AWAY_REASON: &str = "server shutting down";

/// The process's shutdown handle: one token every long-lived task watches, and
/// one tracker the drain waits on. Cheap to clone; every clone is the same
/// handle. A fresh one is never cancelled until something calls [`Self::cancel`].
#[derive(Clone, Default)]
pub struct Shutdown {
    token: CancellationToken,
    tasks: TaskTracker,
}

impl Shutdown {
    /// A handle that has not been cancelled and tracks nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts the shutdown: every watcher of this handle sees it at once.
    pub fn cancel(&self) {
        self.token.cancel();
    }

    /// Whether the shutdown has started.
    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Resolves once the shutdown has started.
    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }

    /// Wraps `future` so the drain waits for it to finish.
    pub fn track<F: Future>(&self, future: F) -> TrackedFuture<F> {
        self.tasks.track_future(future)
    }

    /// Spawns `future` on a task the drain waits for.
    pub fn spawn<F>(&self, future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.tasks.spawn(future)
    }
}

/// Serves `app` on `listener` until `shutdown` is cancelled, then drains: the
/// in-flight requests and every tracked task finish, or `drain` elapses from
/// the cancel. Either way it returns `Ok`: a stop was asked for, and a non-zero
/// exit would read to a restart policy as a crash.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    shutdown: Shutdown,
    drain: Duration,
) -> std::io::Result<()> {
    let token = shutdown.token.clone();
    let tasks = shutdown.tasks.clone();
    let drained = async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(token.cancelled_owned())
        .await?;
        // axum stops counting a WebSocket at its 101, so its own drain returns
        // while socket tasks still run; the tracker is what waits for them.
        tasks.close();
        tasks.wait().await;
        Ok(())
    };
    tokio::pin!(drained);
    tokio::select! {
        result = &mut drained => return result,
        () = shutdown.cancelled() => {}
    }
    // The budget starts at the signal: the stop timeout it must fit under does.
    match tokio::time::timeout(drain, &mut drained).await {
        Ok(result) => result,
        Err(_) => {
            tracing::warn!("the shutdown drain reached its deadline; exiting with work in flight");
            Ok(())
        }
    }
}

/// Installs the SIGTERM (a container stop) and SIGINT (Ctrl-C) handlers now, and
/// returns a future that resolves on the first of either. Installed eagerly so a
/// failure is a boot error for the caller to propagate, not a lost signal later.
/// A second signal during the drain does nothing: the drain's deadline is what
/// bounds a stop, and a forced exit would cut the writes the drain protects.
pub fn signal() -> std::io::Result<impl Future<Output = ()> + Send + 'static> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}
