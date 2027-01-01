// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! A maintenance tick that panics costs that tick and leaves a line naming its
//! loop; a session that fails costs that session and leaves a line naming it.
//! Neither line carries the panic's payload or the database's message.

mod support;

use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::net_sessions::NetSessionRepo;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use netroll_app::maintenance::{run_isolated, spawn_maintenance_loop};
use netroll_app::presence_monitor::{
    AUTO_CLOSE_MILLIS, STALL_THRESHOLD_MILLIS, run_presence_monitor_tick,
};
use netroll_app::state::AppState;
use netroll_domain::deletion::DELETION_GRACE_MILLIS;
use netroll_domain::net::NetDefinition;
use netroll_domain::net::schedule::{RawSchedule, parse_schedule};
use netroll_domain::net::validation::{RawNetDefinition, parse_net_definition_fields};
use netroll_domain::net::wire::{NetConnectionWire, connection_set_from_wire};
use netroll_domain::ports::live::StartOutcome;
use netroll_domain::ports::storage::{StorageError, StorageFault};
use netroll_domain::ports::{BoxFuture, Clock, MailError, Mailer, NetSummaryMail};
use serde_json::json;
use support::app::{TestApp, test_app_configured};
use support::log_capture::{CapturedEvent, LogCapture};
use tracing::Level;
use uuid::Uuid;

/// Every bounded wait in this file, far under the finalizer's 60 s period.
const WAIT: Duration = Duration::from_secs(5);

/// The helper tests' period: short enough that a next tick is soon.
const SHORT_PERIOD: Duration = Duration::from_millis(10);

/// The instant every test clock starts from.
const NOW_MILLIS: u64 = 1_800_000_000_000;

/// The read a `PanickingClock` counts from 1 and so never reaches.
const NEVER: u64 = 0;

/// Carried only by a panic, so no log line may hold it.
const PANIC_SENTINEL: &str = "ZzLoopPanic5b1dZz";

/// Carried only by the refusing trigger's message, so no log line may hold it.
const RAISE_SENTINEL: &str = "ZzSessionRefused9e27Zz";

// --- Fakes -----------------------------------------------------------------

/// Fails any test that sends mail: nothing here has a delivery address.
struct NoMail;

impl Mailer for NoMail {
    fn send_magic_link<'a>(
        &'a self,
        _to: &'a str,
        _link: &'a str,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        unreachable!("no sign-in happens here")
    }
    fn send_email_change<'a>(
        &'a self,
        _to: &'a str,
        _link: &'a str,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        unreachable!("no address changes here")
    }
    fn send_email_change_notice<'a>(
        &'a self,
        _to: &'a str,
        _new_email: &'a str,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        unreachable!("no address changes here")
    }
    fn send_net_summary<'a>(
        &'a self,
        _to: &'a str,
        _summary: &'a NetSummaryMail,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        unreachable!("no net here delivers a summary")
    }
}

/// Stands at `NOW_MILLIS` and panics on its `panics_on`th read, counted from 1.
struct PanickingClock {
    reads: AtomicU64,
    panics_on: u64,
}

impl PanickingClock {
    fn on_read(panics_on: u64) -> Arc<Self> {
        Arc::new(Self {
            reads: AtomicU64::new(0),
            panics_on,
        })
    }
}

impl Clock for PanickingClock {
    fn now_epoch_millis(&self) -> u64 {
        let read = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(read != self.panics_on, "{PANIC_SENTINEL}");
        NOW_MILLIS
    }
}

// --- Harness ---------------------------------------------------------------

async fn test_app() -> TestApp {
    test_app_configured(|mut state| {
        state.delivery.mailer = Arc::new(NoMail);
        state
    })
    .await
}

async fn seed_account(app: &TestApp, email: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO accounts (id, email) VALUES ($1, $2)")
        .bind(id)
        .bind(email)
        .execute(&app.pool)
        .await
        .expect("seed account");
    id
}

async fn seed_net(app: &TestApp, owner: Uuid, title: &str) -> NetDefinition {
    let fields = parse_net_definition_fields(RawNetDefinition {
        title: Some(title.to_owned()),
        description: None,
        country: None,
        state: None,
        grid: None,
        net_category: Some("traffic".to_owned()),
        net_type: Some("open".to_owned()),
        expected_duration: None,
        visibility: None,
    })
    .expect("valid fields");
    let wires: Vec<NetConnectionWire> = serde_json::from_value(json!([
        {
            "id": Uuid::now_v7(), "position": 0, "kind": "hf", "plannedFrequencyHz": 14_230_000,
            "band": "20m", "mode": "ssb"
        }
    ]))
    .expect("connection wire");
    let connections =
        connection_set_from_wire(&wires).unwrap_or_else(|_| panic!("valid connections"));
    NetDefinitionRepo::new(app.pool.clone())
        .create(
            &fields,
            &connections,
            owner,
            &format!("tok-{}", Uuid::now_v7().simple()),
            NOW_MILLIS,
        )
        .await
        .expect("seed net")
}

/// One owner and two live sessions it runs, in the order the presence tick
/// reads them; the list has no `ORDER BY`, so the order is read, not assumed.
async fn two_live_sessions(app: &TestApp) -> (Uuid, [Uuid; 2]) {
    let owner = seed_account(app, "owner@example.com").await;
    for title in ["Morning Net", "Evening Net"] {
        let net = seed_net(app, owner, title).await;
        let started = NetSessionRepo::new(app.pool.clone())
            .start(&net, Some(owner), None, NOW_MILLIS)
            .await
            .expect("start");
        assert!(
            matches!(started, StartOutcome::Started(_)),
            "arranged: live"
        );
    }
    (owner, sessions_in_tick_order(app).await)
}

async fn sessions_in_tick_order(app: &TestApp) -> [Uuid; 2] {
    let live = app
        .state
        .live
        .net_sessions
        .list_live_control_states()
        .await
        .expect("list live");
    let ids: Vec<Uuid> = live.iter().map(|session| session.session_id).collect();
    ids.try_into().expect("arranged: two live sessions")
}

async fn eventually<F, Fut>(check: F) -> bool
where
    F: Fn() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if check().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn error_lines(capture: &LogCapture) -> Vec<CapturedEvent> {
    capture
        .events()
        .into_iter()
        .filter(|event| event.level == Level::ERROR)
        .collect()
}

/// The `loop` and `class` of every error line, in the order they were logged.
fn error_classes(capture: &LogCapture) -> Vec<(Option<String>, Option<String>)> {
    error_lines(capture)
        .iter()
        .map(|line| {
            (
                line.field("loop").map(str::to_owned),
                line.field("class").map(str::to_owned),
            )
        })
        .collect()
}

fn panicked(loop_name: &str) -> (Option<String>, Option<String>) {
    (Some(loop_name.to_owned()), Some("panicked".to_owned()))
}

// --- The shared loop -------------------------------------------------------

#[tokio::test]
async fn a_tick_that_panics_is_logged_and_the_next_tick_completes() {
    let capture = LogCapture::start();
    let started = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicUsize::new(0));
    spawn_maintenance_loop(SHORT_PERIOD, {
        let (started, completed) = (started.clone(), completed.clone());
        move || {
            let (started, completed) = (started.clone(), completed.clone());
            run_isolated("zz-test-loop", async move {
                let run = started.fetch_add(1, Ordering::SeqCst) + 1;
                assert!(run != 1, "{PANIC_SENTINEL}");
                completed.fetch_add(1, Ordering::SeqCst);
            })
        }
    });

    let went_on = eventually(|| async { completed.load(Ordering::SeqCst) >= 2 }).await;
    assert!(
        went_on,
        "ticks after the panic must complete: {} started, {} completed",
        started.load(Ordering::SeqCst),
        completed.load(Ordering::SeqCst)
    );
    assert_eq!(error_classes(&capture), [panicked("zz-test-loop")]);
    assert!(!capture.text().contains(PANIC_SENTINEL));
}

/// A slow sweep must finish before the next begins, however far behind its
/// period it falls.
#[tokio::test]
async fn a_tick_that_outlasts_its_period_never_overlaps_the_next() {
    let running = Arc::new(AtomicUsize::new(0));
    let most_at_once = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicUsize::new(0));
    spawn_maintenance_loop(SHORT_PERIOD, {
        let counters = (running, most_at_once.clone(), completed.clone());
        move || {
            let (running, most_at_once, completed) = counters.clone();
            run_isolated("zz-test-loop", async move {
                let now_running = running.fetch_add(1, Ordering::SeqCst) + 1;
                most_at_once.fetch_max(now_running, Ordering::SeqCst);
                tokio::time::sleep(SHORT_PERIOD * 5).await;
                running.fetch_sub(1, Ordering::SeqCst);
                completed.fetch_add(1, Ordering::SeqCst);
            })
        }
    });

    assert!(
        eventually(|| async { completed.load(Ordering::SeqCst) >= 3 }).await,
        "the slow tick runs repeatedly"
    );
    assert_eq!(most_at_once.load(Ordering::SeqCst), 1);
}

// --- Every spawner ---------------------------------------------------------

type TestClock = Arc<dyn Clock + Send + Sync>;

fn spawn_finalizer(state: &AppState, clock: TestClock) {
    netroll_app::finalizer::spawn_deletion_finalizer(
        state.identity.accounts.clone(),
        state.nets.net_definitions.clone(),
        clock,
        state.runtime.avatar_store.clone(),
    );
}

fn spawn_materializer(state: &AppState, clock: TestClock) {
    netroll_app::occurrence_spawner::spawn_occurrence_materializer(
        state.nets.schedules.clone(),
        clock,
    );
}

fn spawn_presence_monitor(state: &AppState, clock: TestClock) {
    netroll_app::presence_monitor::spawn_session_presence_monitor(
        state.live.net_sessions.clone(),
        state.commit_publisher(),
        state.live.session_presence.clone(),
        clock,
        state.delivery_service(),
    );
}

fn spawn_pruner(state: &AppState, clock: TestClock) {
    netroll_app::retention::spawn_retention_pruner(
        state.identity.magic_links.clone(),
        state.identity.sessions.clone(),
        state.identity.email_changes.clone(),
        clock,
        1_000,
    );
}

fn spawn_sweeper(state: &AppState, clock: TestClock) {
    netroll_app::delivery_sweeper::spawn_delivery_sweeper(
        state.delivery.delivery_jobs.clone(),
        state.delivery_service(),
        clock,
    );
}

/// One loop name, the clock read that opens its work (the finalizer's second
/// step reads second), and its spawner.
type LoopCase = (&'static str, u64, fn(&AppState, TestClock));

/// Every spawner once. Here the name is the spawner's, not a loop's, and the
/// number is how many clock reads its whole tick takes.
const SPAWNERS: [LoopCase; 5] = [
    ("finalizer", 2, spawn_finalizer),
    ("materializer", 1, spawn_materializer),
    ("presence monitor", 1, spawn_presence_monitor),
    ("pruner", 1, spawn_pruner),
    ("sweeper", 1, spawn_sweeper),
];

const LOOPS: [LoopCase; 6] = [
    ("deletion-finalizer", 1, spawn_finalizer),
    ("ownerless-archive", 2, spawn_finalizer),
    ("occurrence-materializer", 1, spawn_materializer),
    ("presence-monitor", 1, spawn_presence_monitor),
    ("token-retention", 1, spawn_pruner),
    ("delivery-sweep", 1, spawn_sweeper),
];

#[tokio::test]
async fn a_panic_in_any_loop_is_logged_under_that_loops_name() {
    let app = test_app().await;
    let mut wrong = Vec::new();
    for (name, panicking_read, spawn) in LOOPS {
        let capture = LogCapture::start();
        spawn(&app.state, PanickingClock::on_read(panicking_read));
        eventually(|| async { !error_lines(&capture).is_empty() }).await;
        let logged = error_classes(&capture);
        if logged != [panicked(name)] {
            wrong.push(format!("{name}: {logged:?}"));
        }
        assert!(!capture.text().contains(PANIC_SENTINEL), "{name}");
    }
    assert!(wrong.is_empty(), "wrong lines:\n{}", wrong.join("\n"));
}

// --- The finalizer's two steps ---------------------------------------------

async fn is_archived(app: &TestApp, net: Uuid) -> bool {
    sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM net_definitions WHERE id = $1")
        .bind(net)
        .fetch_one(&app.pool)
        .await
        .expect("read the net")
}

#[tokio::test]
async fn a_panic_in_the_deletion_step_does_not_skip_the_ownerless_step() {
    let app = test_app().await;
    let owner = seed_account(&app, "owner@example.com").await;
    let net = seed_net(&app, owner, "Orphaned Net").await;
    sqlx::query("DELETE FROM net_definition_owners WHERE net_definition_id = $1")
        .bind(net.id)
        .execute(&app.pool)
        .await
        .expect("arranged: ownerless");

    let capture = LogCapture::start();
    spawn_finalizer(&app.state, PanickingClock::on_read(1));

    assert!(
        eventually(|| is_archived(&app, net.id)).await,
        "the first tick archives the net: {:?}",
        error_classes(&capture)
    );
    assert_eq!(error_classes(&capture), [panicked("deletion-finalizer")]);
    assert!(!capture.text().contains(PANIC_SENTINEL));
}

/// Keeps every account delete uncommitted for a moment, in this test's own
/// database only: an archive sweep that did not wait for the deletion sweep
/// reads the owner row as still there.
async fn hold_account_deletes_open(app: &TestApp) {
    for statement in [
        "CREATE FUNCTION zz_hold_delete() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM pg_sleep(0.5); RETURN OLD; END $$",
        "CREATE TRIGGER zz_hold_delete BEFORE DELETE ON accounts
         FOR EACH ROW EXECUTE FUNCTION zz_hold_delete()",
    ] {
        sqlx::query(statement)
            .execute(&app.pool)
            .await
            .expect("install the holding trigger");
    }
}

/// The deletion empties the owner set, so the archive has to follow it. Two
/// accounts leave three nets, so neither count can pass for the other, or for a
/// count of one.
#[tokio::test]
async fn a_net_orphaned_by_the_deletion_step_is_archived_in_the_same_tick() {
    let app = test_app().await;
    let mut nets = Vec::new();
    for (email, titles) in [
        ("leaving@example.com", &["Leaving Net", "Second Net"][..]),
        ("also-leaving@example.com", &["Third Net"][..]),
    ] {
        let owner = seed_account(&app, email).await;
        for title in titles {
            nets.push(seed_net(&app, owner, title).await.id);
        }
        sqlx::query("UPDATE accounts SET deleted_at = to_timestamp($2) WHERE id = $1")
            .bind(owner)
            .bind(((NOW_MILLIS - DELETION_GRACE_MILLIS) / 1_000 - 1) as f64)
            .execute(&app.pool)
            .await
            .expect("arranged: past the grace window");
    }
    hold_account_deletes_open(&app).await;

    let capture = LogCapture::start();
    spawn_finalizer(&app.state, PanickingClock::on_read(NEVER));

    for net in nets {
        assert!(eventually(|| is_archived(&app, net)).await);
    }
    for (counted, count) in [("finalized", "2"), ("archived", "3")] {
        assert!(
            eventually(|| async { capture.with_field(Level::INFO, counted, count).len() == 1 })
                .await,
            "one line says {counted} = {count}"
        );
    }
}

// --- What a tick that worked says ------------------------------------------

#[tokio::test]
async fn a_materializer_tick_that_adds_occurrences_logs_how_many() {
    let app = test_app().await;
    let owner = seed_account(&app, "owner@example.com").await;
    let net = seed_net(&app, owner, "Weekly Net").await;
    let schedule = parse_schedule(RawSchedule {
        kind: Some("recurring".to_owned()),
        timezone: Some("UTC".to_owned()),
        frequency: Some("weekly".to_owned()),
        time_of_day: Some("20:00".to_owned()),
        weekday: Some("monday".to_owned()),
        ..RawSchedule::default()
    })
    .expect("valid schedule");
    app.state
        .nets
        .schedules
        .set_schedule(net.id, &schedule, NOW_MILLIS)
        .await
        .expect("arranged: scheduled");
    let missing = sqlx::query("DELETE FROM net_occurrences WHERE definition_id = $1")
        .bind(net.id)
        .execute(&app.pool)
        .await
        .expect("arranged: nothing materialized")
        .rows_affected();
    assert!(missing > 0, "arranged: occurrences to add back");

    let capture = LogCapture::start();
    spawn_materializer(&app.state, PanickingClock::on_read(NEVER));

    let count = missing.to_string();
    assert!(
        eventually(|| async { capture.with_field(Level::INFO, "spawned", &count).len() == 1 })
            .await,
        "one line says spawned = {count}"
    );
}

/// A tick with nothing to do is silent, or an idle instance would log one line
/// per loop per period for good.
#[tokio::test]
async fn a_tick_with_nothing_to_do_logs_nothing() {
    let app = test_app().await;
    for (name, reads, spawn) in SPAWNERS {
        let capture = LogCapture::start();
        let clock = PanickingClock::on_read(NEVER);
        spawn(&app.state, clock.clone());
        // On this one-thread runtime a tick yields only while it waits on the
        // database, holding a connection or opening one. So a pool all idle
        // after the last clock read means it has said all it will say.
        let finished = eventually(|| async {
            clock.reads.load(Ordering::SeqCst) == reads
                && app.pool.num_idle() == app.pool.size() as usize
        })
        .await;
        assert!(finished, "{name}: the first tick ends");
        let said: Vec<_> = capture
            .events()
            .into_iter()
            .filter(|event| event.target.starts_with("netroll") && event.level <= Level::INFO)
            .collect();
        assert!(said.is_empty(), "{name}: {said:#?}");
    }
}

// --- The presence tick, session by session ---------------------------------

/// What a presence tick owes a session, and how a session comes to be owed it.
#[derive(Debug, Clone, Copy)]
enum Step {
    Stall,
    Resume,
    AutoClose,
}

impl Step {
    async fn arrange(self, app: &TestApp, owner: Uuid, sessions: [Uuid; 2]) {
        let stalled_at = match self {
            Step::Stall => return,
            Step::Resume => NOW_MILLIS - 1,
            Step::AutoClose => NOW_MILLIS - AUTO_CLOSE_MILLIS,
        };
        for session in sessions {
            app.state
                .live
                .net_sessions
                .stall(session, stalled_at)
                .await
                .expect("arranged: stalled");
            if matches!(self, Step::Resume) {
                app.state
                    .live
                    .session_presence
                    .heartbeat(session, owner, NOW_MILLIS);
            }
        }
    }

    /// The condition the refusing trigger raises for this step, and the
    /// `class` and `sqlstate` its line must carry: no two steps share a code.
    fn refusal(self) -> [&'static str; 3] {
        match self {
            Step::Stall => ["check_violation", "constraint", "23514"],
            Step::Resume => ["foreign_key_violation", "constraint", "23503"],
            Step::AutoClose => ["raise_exception", "query", "P0001"],
        }
    }

    /// The session's `(lifecycle, control_state)` before the step and after it.
    fn states(self) -> [(&'static str, &'static str); 2] {
        match self {
            Step::Stall => [("live", "active"), ("live", "stalled")],
            Step::Resume => [("live", "stalled"), ("live", "active")],
            Step::AutoClose => [("live", "stalled"), ("closed", "stalled")],
        }
    }
}

/// Makes every write to `session` fail, in this test's own database only.
async fn refuse_writes_to(app: &TestApp, session: Uuid, condition: &str) {
    for statement in [
        format!(
            "CREATE FUNCTION zz_refuse_session() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION '{RAISE_SENTINEL}' USING ERRCODE = '{condition}'; END $$"
        ),
        format!(
            "CREATE TRIGGER zz_refuse_session BEFORE UPDATE ON net_sessions
             FOR EACH ROW WHEN (OLD.id = '{session}') EXECUTE FUNCTION zz_refuse_session()"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&app.pool)
            .await
            .expect("install the refusing trigger");
    }
}

async fn session_state(app: &TestApp, session: Uuid) -> (String, String) {
    sqlx::query_as("SELECT lifecycle, control_state FROM net_sessions WHERE id = $1")
        .bind(session)
        .fetch_one(&app.pool)
        .await
        .expect("read the session")
}

async fn presence_tick(app: &TestApp) -> Result<(), StorageError> {
    run_presence_monitor_tick(
        app.state.live.net_sessions.as_ref(),
        &app.state.commit_publisher(),
        &app.state.live.session_presence,
        NOW_MILLIS,
        STALL_THRESHOLD_MILLIS,
        AUTO_CLOSE_MILLIS,
        &app.state.delivery_service(),
    )
    .await
}

async fn a_refused_session_costs_only_itself(step: Step) {
    let app = test_app().await;
    let (owner, sessions) = two_live_sessions(&app).await;
    step.arrange(&app, owner, sessions).await;
    let [refused, next] = sessions_in_tick_order(&app).await;
    let [condition, class, sqlstate] = step.refusal();
    refuse_writes_to(&app, refused, condition).await;
    let [before, after] = step.states();
    let owned = |(lifecycle, control): (&str, &str)| (lifecycle.to_owned(), control.to_owned());

    let capture = LogCapture::start();
    let ticked = presence_tick(&app).await;

    assert_eq!(
        session_state(&app, next).await,
        owned(after),
        "{step:?}: the next session is served; the tick said {ticked:?}"
    );
    assert_eq!(
        session_state(&app, refused).await,
        owned(before),
        "{step:?}: the refused write did not land"
    );
    assert!(ticked.is_ok(), "{step:?}: only a session failed");
    let lines = error_lines(&capture);
    assert_eq!(lines.len(), 1, "{step:?}: one line: {lines:#?}");
    let refused_id = refused.to_string();
    for (field, value) in [
        ("loop", "presence-monitor"),
        ("class", class),
        ("sqlstate", sqlstate),
        ("net_session_id", refused_id.as_str()),
    ] {
        assert_eq!(lines[0].field(field), Some(value), "{step:?}: {field}");
    }
    assert!(!capture.text().contains(RAISE_SENTINEL), "{step:?}");
}

#[tokio::test]
async fn a_session_whose_stall_fails_does_not_stop_the_next_ones() {
    a_refused_session_costs_only_itself(Step::Stall).await;
}

#[tokio::test]
async fn a_session_whose_resume_fails_does_not_stop_the_next_ones() {
    a_refused_session_costs_only_itself(Step::Resume).await;
}

#[tokio::test]
async fn a_session_whose_auto_close_fails_does_not_stop_the_next_ones() {
    a_refused_session_costs_only_itself(Step::AutoClose).await;
}

/// Without the list there is no session to name, so the tick itself fails.
#[tokio::test]
async fn a_tick_that_cannot_list_the_sessions_fails_whole() {
    let app = test_app().await;
    app.pool.close().await;

    let capture = LogCapture::start();
    let ticked = presence_tick(&app).await;

    assert!(
        matches!(
            ticked,
            Err(StorageError::Fault {
                class: StorageFault::PoolClosed,
                ..
            })
        ),
        "{ticked:?}"
    );
    assert_eq!(error_lines(&capture).len(), 0, "the spawner logs it");
}

/// An unreachable database fails every session alike, and each would wait out
/// the pool's acquire timeout to find that out.
async fn a_cut_off_session_ends_the_tick(step: Step) {
    let app = test_app().await;
    let (owner, sessions) = two_live_sessions(&app).await;
    step.arrange(&app, owner, sessions).await;
    let [cut_off, next] = sessions_in_tick_order(&app).await;
    refuse_writes_to(&app, cut_off, "admin_shutdown").await;
    let [before, _] = step.states();

    let capture = LogCapture::start();
    let ticked = presence_tick(&app).await;

    let (lifecycle, control) = session_state(&app, next).await;
    assert_eq!(
        (lifecycle.as_str(), control.as_str()),
        before,
        "{step:?}: the next session waits for the next tick; this one said {ticked:?}"
    );
    let error = ticked.expect_err("the tick fails");
    assert_eq!(error.sqlstate(), Some("57P01"), "{step:?}");
    let named: Vec<_> = capture
        .events()
        .into_iter()
        .filter(|event| event.level == Level::ERROR || event.field("net_session_id").is_some())
        .collect();
    assert!(
        named.is_empty(),
        "{step:?}: the spawner logs it: {named:#?}"
    );
}

#[tokio::test]
async fn a_stall_that_finds_the_database_gone_ends_the_tick() {
    a_cut_off_session_ends_the_tick(Step::Stall).await;
}

#[tokio::test]
async fn a_resume_that_finds_the_database_gone_ends_the_tick() {
    a_cut_off_session_ends_the_tick(Step::Resume).await;
}

#[tokio::test]
async fn an_auto_close_that_finds_the_database_gone_ends_the_tick() {
    a_cut_off_session_ends_the_tick(Step::AutoClose).await;
}
