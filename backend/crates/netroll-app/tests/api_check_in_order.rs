// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Which refusal a check-in add or edit answers with when several apply, and
//! what it does after the write. A refusal answered early must not hide one that
//! says more, nor charge a caller for a request that could never succeed.

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use netroll_app::enrichment::EnrichmentSink;
use netroll_app::ws::hub::HubMessage;
use serde_json::{Value, json};
use support::accounts::{account_id, sign_in_consent_callsign};
use support::app::{TestApp, test_app, test_app_configured};
use support::http::send_json;
use support::log_capture::LogCapture;
use support::nets::{add_check_in, create_net, grant, start_session};
use uuid::Uuid;

// More requests than the self check-in limiter's burst of ten.
const PAST_THE_BURST: usize = 15;

const CLOSED: &str = "/errors/session-already-closed";
const FORBIDDEN: &str = "/errors/forbidden";
const LOG_UNREAD: &str = "/errors/internal";

/// A live session with its owner, `w1aw`.
struct Net {
    app: TestApp,
    owner: String,
    session: String,
}

impl Net {
    async fn started(app: TestApp) -> Self {
        let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
        let definition = create_net(&app, &owner).await;
        let session = start_session(&app, &owner, &definition).await;
        Self {
            app,
            owner,
            session,
        }
    }

    fn check_ins(&self) -> String {
        format!("/api/net-sessions/{}/check-ins", self.session)
    }

    fn id(&self) -> Uuid {
        self.session.parse().expect("the session id is a uuid")
    }

    async fn participant(&self, callsign: &str) -> String {
        sign_in_consent_callsign(&self.app, &format!("{callsign}@example.com"), callsign).await
    }

    async fn staff(&self, callsign: &str, role: &str) -> String {
        let cookie = self.participant(callsign).await;
        grant(&self.app, &self.owner, &self.session, callsign, role).await;
        cookie
    }

    async fn close(&self) {
        let (status, _) = send_json(
            self.app.router(),
            "POST",
            &format!("/api/net-sessions/{}/close", self.session),
            None,
            Some(&self.owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "arranged: the session closes");
    }

    async fn add(&self, cookie: &str, body: &Value) -> Answer {
        self.send("POST", &self.check_ins(), cookie, body).await
    }

    async fn edit(&self, cookie: &str, check_in: &str, body: &Value) -> Answer {
        let uri = format!("{}/{check_in}", self.check_ins());
        self.send("PUT", &uri, cookie, body).await
    }

    async fn send(&self, method: &str, uri: &str, cookie: &str, body: &Value) -> Answer {
        let (status, body) = send_json(
            self.app.router(),
            method,
            uri,
            Some(body.clone()),
            Some(cookie),
        )
        .await;
        Answer { status, body }
    }

    async fn lock(&self, cookie: &str, check_in: &str) {
        let (status, _) = send_json(
            self.app.router(),
            "POST",
            &format!("{}/{check_in}/lock", self.check_ins()),
            None,
            Some(cookie),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "arranged: the lease is taken");
    }

    /// Changes the account's stored row, past every check the API makes.
    async fn store(&self, account: Uuid, change: &str) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE accounts SET {change} WHERE id = $1"
        )))
        .bind(account)
        .execute(&self.app.pool)
        .await
        .expect("change the stored account");
    }

    /// Makes the session's first event unreadable and returns what it held.
    async fn break_log(&self) -> Value {
        let held: Value = sqlx::query_scalar(
            "SELECT payload FROM session_events WHERE session_id = $1 AND seq = 1",
        )
        .bind(self.id())
        .fetch_one(&self.app.pool)
        .await
        .expect("the first event");
        self.write_first_event(&json!("not an event")).await;
        held
    }

    async fn write_first_event(&self, payload: &Value) {
        sqlx::query("UPDATE session_events SET payload = $2 WHERE session_id = $1 AND seq = 1")
            .bind(self.id())
            .bind(payload)
            .execute(&self.app.pool)
            .await
            .expect("rewrite the first event");
    }

    async fn events(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM session_events WHERE session_id = $1")
            .bind(self.id())
            .fetch_one(&self.app.pool)
            .await
            .expect("count the events")
    }
}

struct Answer {
    status: StatusCode,
    body: Value,
}

impl Answer {
    fn problem(&self) -> &str {
        self.body["type"].as_str().unwrap_or("no problem")
    }

    /// Two fields can share a problem type; the detail then names the field.
    fn is(&self, expected: Refusal) -> bool {
        self.problem() == expected.problem
            && expected.field.is_none_or(|field| {
                self.body["detail"]
                    .as_str()
                    .is_some_and(|detail| detail.contains(field))
            })
    }
}

#[derive(Clone, Copy, Debug)]
struct Refusal {
    problem: &'static str,
    field: Option<&'static str>,
}

const fn refusal(problem: &'static str) -> Refusal {
    Refusal {
        problem,
        field: None,
    }
}

const fn refusal_of(field: &'static str) -> Refusal {
    Refusal {
        problem: "/errors/validation",
        field: Some(field),
    }
}

/// One field the request can get wrong: its key, the wrong value, a right one,
/// and the answer to the wrong one.
type Fault = (&'static str, Value, Value, Refusal);

fn too_long() -> Value {
    json!("x".repeat(3_000))
}

fn unknown_connection() -> Value {
    json!({ "kind": "connection", "connectionId": Uuid::now_v7() })
}

fn unlisted() -> Value {
    json!({ "kind": "unlisted", "text": "phone patch" })
}

/// The body with every fault from `first` on, and right values before it.
fn body_from(faults: &[Fault], first: usize, rest: &Value) -> Value {
    let mut body = rest.clone();
    for (index, (key, wrong, right, _)) in faults.iter().enumerate() {
        body[*key] = if index < first { right } else { wrong }.clone();
    }
    body
}

fn staff_add_faults() -> Vec<Fault> {
    vec![
        (
            "via",
            unknown_connection(),
            unlisted(),
            refusal("/errors/net-connection-not-found"),
        ),
        (
            "relayedBy",
            json!("!!"),
            json!("w9xyz"),
            refusal("/errors/relayed-by-invalid"),
        ),
        (
            "callsign",
            json!("!!"),
            json!("w5abc"),
            refusal("/errors/callsign-invalid"),
        ),
        (
            "signalReport",
            too_long(),
            json!("59"),
            refusal("/errors/signal-report-invalid"),
        ),
        (
            "staying",
            json!("nope"),
            json!("in-and-out"),
            refusal("/errors/staying-invalid"),
        ),
        ("name", too_long(), json!("Ada"), refusal_of("name")),
        (
            "location",
            too_long(),
            json!("Hartford"),
            refusal_of("location"),
        ),
        (
            "grid",
            json!("!!"),
            json!("FN31"),
            refusal("/errors/grid-invalid"),
        ),
    ]
}

#[tokio::test]
async fn a_staff_add_with_several_faults_answers_for_the_first() {
    let net = Net::started(test_app().await).await;
    let faults = staff_add_faults();
    // The logger's own stored callsign is read last of all, for the log.
    let owner = account_id(&net.app.pool, "w1aw").await;
    net.store(owner, "callsign = '!!'").await;
    let before = net.events().await;

    for (first, (key, _, _, expected)) in faults.iter().enumerate() {
        let answer = net
            .add(&net.owner, &body_from(&faults, first, &json!({})))
            .await;
        assert!(answer.is(*expected), "{key}: {}", answer.body);
    }
    let clean = body_from(&faults, faults.len(), &json!({}));
    assert_eq!(
        net.add(&net.owner, &clean).await.problem(),
        "/errors/callsign-invalid",
        "the logger's stored callsign"
    );
    assert_eq!(net.events().await, before, "a refused add appends nothing");

    net.store(owner, "callsign = 'W1AW'").await;
    assert_eq!(
        net.add(&net.owner, &clean).await.status,
        StatusCode::CREATED,
        "the corrected body is accepted, so no fault above was the test's own"
    );
}

#[tokio::test]
async fn an_add_to_a_closed_session_is_refused_before_any_field_is_read() {
    let net = Net::started(test_app().await).await;
    let participant = net.participant("w2bcd").await;
    net.close().await;

    for (key, wrong, _, _) in staff_add_faults() {
        let mut body = json!({ "callsign": "w5abc" });
        body[key] = wrong;
        assert_eq!(net.add(&net.owner, &body).await.problem(), CLOSED, "{key}");
        assert_eq!(
            net.add(&participant, &body).await.problem(),
            CLOSED,
            "{key}, by a participant"
        );
    }
}

#[tokio::test]
async fn a_relays_report_is_refused_unread_but_after_the_callsign() {
    let net = Net::started(test_app().await).await;
    let relay = net.staff("w3rly", "relay").await;

    let unread = json!({ "callsign": "w5abc", "signalReport": too_long(), "staying": "nope" });
    assert_eq!(net.add(&relay, &unread).await.problem(), FORBIDDEN);
    let wrong_callsign = json!({ "callsign": "!!", "signalReport": "59" });
    assert_eq!(
        net.add(&relay, &wrong_callsign).await.problem(),
        "/errors/callsign-invalid"
    );
}

#[tokio::test]
async fn a_self_check_in_with_several_faults_answers_for_the_first() {
    let net = Net::started(test_app().await).await;
    let me = net.participant("w2bcd").await;
    let account = account_id(&net.app.pool, "w2bcd").await;
    net.store(
        account,
        "email_verified_at = NULL, callsign = NULL, display_name = repeat('x', 3000), \
         location = repeat('x', 3000), grid = '!!'",
    )
    .await;
    let log = net.break_log().await;
    let before = net.events().await;
    let mut body = json!({
        "callsign": "ignored",
        "via": unknown_connection(),
        "relayedBy": "!!",
        "signalReport": "59",
        "staying": "nope",
    });
    let refused = async |step: &str, body: &Value, expected: Refusal| {
        let answer = net.add(&me, body).await;
        assert!(answer.is(expected), "{step}: {}", answer.body);
    };

    refused("via", &body, refusal("/errors/net-connection-not-found")).await;
    body["via"] = unlisted();
    refused("relayed by", &body, refusal(FORBIDDEN)).await;
    body["relayedBy"] = Value::Null;
    refused("email", &body, refusal("/errors/email-unverified")).await;
    net.store(account, "email_verified_at = now()").await;
    refused("no callsign", &body, refusal("/errors/callsign-required")).await;
    net.store(account, "callsign = '!!'").await;
    refused("callsign", &body, refusal("/errors/callsign-invalid")).await;
    net.store(account, "callsign = 'W2BCD'").await;
    // Not one of these is charged, or the steps below would run out of quota.
    for _ in 0..PAST_THE_BURST {
        refused("log", &body, refusal(LOG_UNREAD)).await;
    }
    net.write_first_event(&log).await;

    refused("report", &body, refusal(FORBIDDEN)).await;
    body["signalReport"] = Value::Null;
    refused("free text", &body, refusal(FORBIDDEN)).await;
    body["via"] = Value::Null;
    refused("name", &body, refusal_of("name")).await;
    net.store(account, "display_name = 'Bea'").await;
    refused("location", &body, refusal_of("location")).await;
    net.store(account, "location = 'Hartford'").await;
    refused("grid", &body, refusal("/errors/grid-invalid")).await;
    net.store(account, "grid = 'FN31'").await;
    refused("staying", &body, refusal("/errors/staying-invalid")).await;
    assert_eq!(net.events().await, before, "a refused add appends nothing");

    body["staying"] = json!("in-and-out");
    assert_eq!(net.add(&me, &body).await.status, StatusCode::CREATED);
    body["staying"] = json!("nope");
    refused("repeat", &body, refusal("/errors/staying-invalid")).await;
    body["staying"] = Value::Null;
    assert_eq!(
        net.add(&me, &body).await.status,
        StatusCode::OK,
        "already in"
    );
}

#[tokio::test]
async fn a_blocked_accounts_attempts_are_refused_as_blocked_and_never_as_rate_limited() {
    let net = Net::started(test_app().await).await;
    let blocked = net.participant("w2bcd").await;
    let entry = net.add(&blocked, &json!({ "callsign": "w2bcd" })).await;
    let entry = entry.body["roster"][0]["checkInId"]
        .as_str()
        .expect("the self entry")
        .to_owned();
    let moderated = net
        .send(
            "POST",
            &format!("{}/{entry}/moderate", net.check_ins()),
            &net.owner,
            &json!({ "block": true, "expectedVersion": 1 }),
        )
        .await;
    assert_eq!(moderated.status, StatusCode::OK, "{}", moderated.body);

    // The report is refused too, later: the block is what the caller must hear.
    let body = json!({ "callsign": "w2bcd", "signalReport": "59" });
    for attempt in 0..PAST_THE_BURST {
        assert_eq!(
            net.add(&blocked, &body).await.problem(),
            "/errors/account-blocked",
            "attempt {attempt}"
        );
    }
}

#[tokio::test]
async fn a_self_check_in_refused_for_what_it_carries_is_charged() {
    let net = Net::started(test_app().await).await;
    for (callsign, body) in [
        (
            "w2bcd",
            json!({ "callsign": "w2bcd", "signalReport": "59" }),
        ),
        ("w2bce", json!({ "callsign": "w2bce", "via": unlisted() })),
        ("w2bcf", json!({ "callsign": "w2bcf", "staying": "nope" })),
    ] {
        let me = net.participant(callsign).await;
        // The limiter refills while the test runs, so the bound is not the burst.
        let mut answers = Vec::new();
        while answers.len() < 200 && answers.last() != Some(&"/errors/rate-limited".to_owned()) {
            answers.push(net.add(&me, &body).await.problem().to_owned());
        }
        assert_ne!(answers[0], "/errors/rate-limited", "{callsign}");
        assert_eq!(
            answers.last().map(String::as_str),
            Some("/errors/rate-limited"),
            "{body}: a flood of refused requests is never throttled"
        );
    }
}

#[tokio::test]
async fn an_add_is_published_before_its_late_fill_starts() {
    let sink: EnrichmentSink = Arc::new(Mutex::new(Vec::new()));
    let app = test_app_configured(|state| {
        state
            .with_enrichment_sink_for_tests(sink.clone())
            // Long enough for a fill that did not wait to have finished.
            .with_commit_publish_delay_for_tests(Duration::from_millis(300))
    })
    .await;
    let net = Net::started(app).await;
    let mut socket = net.app.state.live.hub.subscribe(net.id());

    // Every fillable field is there, so the fill ends without asking a source.
    let body = json!({
        "callsign": "w5abc", "name": "Ada", "location": "Hartford", "grid": "FN31",
    });
    let add = net.add(&net.owner, &body);
    let published = async {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.recv())
            .await
            .expect("the add is published")
            .expect("the hub is open");
        assert!(matches!(message, HubMessage::Event(_)));
        sink.lock().expect("sink").len()
    };
    let (answer, filled_at_publish) = tokio::join!(add, published);

    assert_eq!(answer.status, StatusCode::CREATED);
    assert_eq!(filled_at_publish, 0, "the fill ran before the publish");
    let finished = async {
        while sink.lock().expect("sink").is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), finished)
        .await
        .expect("the fill runs once the add is out");
}

#[tokio::test]
async fn a_committed_check_in_is_logged_even_when_its_publish_fails() {
    let net = Net::started(test_app().await).await;
    let check_in = add_check_in(&net.app, &net.owner, &net.session, "W5ABC").await;
    let broken = Net {
        app: TestApp {
            state: net.app.state.clone().with_commit_publish_panic_for_tests(),
            ..net.app
        },
        ..net
    };
    let logs = LogCapture::start();
    let logged = |message: &str| {
        logs.events()
            .iter()
            .filter(|event| event.message == message)
            .filter(|event| event.field("net_session_id") == Some(broken.session.as_str()))
            .count()
    };

    let body = json!({ "callsign": "w6abc", "clientEventId": Uuid::now_v7() });
    let added = broken.add(&broken.owner, &body).await;
    assert_eq!(added.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(logged("net session check-in added"), 1);
    let again = broken.add(&broken.owner, &body).await;
    assert_eq!(again.status, StatusCode::OK, "arranged: stored already");
    assert_eq!(
        logged("net session check-in added"),
        1,
        "an add that appended nothing is not logged"
    );
    let stale = json!({ "callsign": "w5abd", "expectedVersion": 9 });
    let refused = broken.edit(&broken.owner, &check_in, &stale).await;
    assert_eq!(refused.problem(), "/errors/stale-version");
    assert_eq!(logged("net session check-in edited"), 0);

    let edited = broken
        .edit(
            &broken.owner,
            &check_in,
            &json!({ "callsign": "w5abd", "expectedVersion": 1 }),
        )
        .await;
    assert_eq!(edited.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(logged("net session check-in edited"), 1);
    for (message, fields) in [
        (
            "net session check-in added",
            vec!["account_id", "net_definition_id", "net_session_id"],
        ),
        (
            "net session check-in edited",
            vec!["account_id", "net_session_id"],
        ),
    ] {
        let events = logs.events();
        let line = events
            .iter()
            .find(|event| event.message == message)
            .expect("logged");
        assert_eq!(line.level, tracing::Level::INFO, "{message}");
        assert_eq!(
            line.fields.keys().map(String::as_str).collect::<Vec<_>>(),
            fields,
            "{message}"
        );
    }
}

fn staff_edit_faults() -> Vec<Fault> {
    let mut faults = vec![
        (
            "callsign",
            json!("!!"),
            json!("w5abc"),
            refusal("/errors/callsign-invalid"),
        ),
        ("name", too_long(), json!("Ada"), refusal_of("name")),
        (
            "location",
            too_long(),
            json!("Hartford"),
            refusal_of("location"),
        ),
        (
            "grid",
            json!("!!"),
            json!("FN31"),
            refusal("/errors/grid-invalid"),
        ),
        (
            "signalReport",
            too_long(),
            json!("59"),
            refusal("/errors/signal-report-invalid"),
        ),
        (
            "staying",
            json!("nope"),
            json!("in-and-out"),
            refusal("/errors/staying-invalid"),
        ),
        (
            "precedence",
            json!("nope"),
            json!("routine"),
            refusal("/errors/precedence-invalid"),
        ),
        (
            "traffic",
            json!(-1),
            json!(2),
            refusal("/errors/traffic-invalid"),
        ),
        // The two notes answer alike, so their own order shows nowhere.
        (
            "notes",
            too_long(),
            json!("late"),
            refusal("/errors/note-invalid"),
        ),
        (
            "publicNote",
            too_long(),
            json!("mobile"),
            refusal("/errors/note-invalid"),
        ),
    ];
    faults.extend(relay_edit_faults().into_iter().skip(1));
    faults
}

fn relay_edit_faults() -> Vec<Fault> {
    vec![
        (
            "staying",
            json!("nope"),
            json!("in-and-out"),
            refusal("/errors/staying-invalid"),
        ),
        (
            "via",
            unknown_connection(),
            unlisted(),
            refusal("/errors/net-connection-not-found"),
        ),
        (
            "relayedBy",
            json!("!!"),
            json!("w9xyz"),
            refusal("/errors/relayed-by-invalid"),
        ),
    ]
}

/// Edits with fewer faults each time, and last with only a stale version.
async fn assert_edit_order(
    net: &Net,
    cookie: &str,
    check_in: &str,
    faults: &[Fault],
    rest: &Value,
) {
    let before = net.events().await;
    for (first, (key, _, _, expected)) in faults.iter().enumerate() {
        let answer = net
            .edit(cookie, check_in, &body_from(faults, first, rest))
            .await;
        assert!(answer.is(*expected), "{key}: {}", answer.body);
    }
    let mut clean = body_from(faults, faults.len(), rest);
    assert_eq!(
        net.edit(cookie, check_in, &clean).await.problem(),
        "/errors/stale-version"
    );
    assert_eq!(net.events().await, before, "a refused edit appends nothing");
    clean["expectedVersion"] = json!(1);
    assert_eq!(
        net.edit(cookie, check_in, &clean).await.status,
        StatusCode::OK,
        "the corrected body is accepted, so no fault above was the test's own"
    );
}

#[tokio::test]
async fn a_staff_edit_with_several_faults_answers_for_the_first() {
    let net = Net::started(test_app().await).await;
    let check_in = add_check_in(&net.app, &net.owner, &net.session, "W5ABC").await;
    let stale = json!({ "expectedVersion": 9 });

    // A partial body needs the stored entry, which is read before any field.
    let log = net.break_log().await;
    let partial = json!({ "callsign": "!!", "expectedVersion": 9 });
    let answer = net.edit(&net.owner, &check_in, &partial).await;
    assert_eq!(answer.problem(), LOG_UNREAD);
    net.write_first_event(&log).await;
    let answer = net.edit(&net.owner, &check_in, &partial).await;
    assert_eq!(
        answer.problem(),
        "/errors/callsign-invalid",
        "the stored version is at hand, and still comes last"
    );

    assert_edit_order(&net, &net.owner, &check_in, &staff_edit_faults(), &stale).await;
}

#[tokio::test]
async fn a_relays_edit_with_several_faults_answers_for_the_first() {
    let net = Net::started(test_app().await).await;
    let relay = net.staff("w3rly", "relay").await;
    let check_in = add_check_in(&net.app, &relay, &net.session, "W5ABC").await;
    let faults = relay_edit_faults();
    let rest = json!({ "callsign": "w5abc", "expectedVersion": 9 });

    let mut refused = body_from(&faults, 0, &rest);
    refused["notes"] = json!("late");
    assert_eq!(
        net.edit(&relay, &check_in, &refused).await.problem(),
        FORBIDDEN
    );
    assert_edit_order(&net, &relay, &check_in, &faults, &rest).await;
}

#[tokio::test]
async fn a_participants_edit_with_several_faults_answers_for_the_first() {
    let net = Net::started(test_app().await).await;
    let me = net.participant("w2bcd").await;
    let logged = add_check_in(&net.app, &net.owner, &net.session, "W5ABC").await;
    let added = net.add(&me, &json!({ "callsign": "w2bcd" })).await;
    let mine = added.body["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .find(|entry| entry["source"] == "self")
        .expect("the self entry")["checkInId"]
        .as_str()
        .expect("checkInId")
        .to_owned();
    let faults = vec![(
        "staying",
        json!("nope"),
        json!("in-and-out"),
        refusal("/errors/staying-invalid"),
    )];
    let rest = json!({ "callsign": "w2bcd", "expectedVersion": 9 });

    let wrong = body_from(&faults, 0, &rest);
    assert_eq!(net.edit(&me, &logged, &wrong).await.problem(), FORBIDDEN);
    let mut refused = wrong.clone();
    refused["notes"] = json!("late");
    assert_eq!(net.edit(&me, &mine, &refused).await.problem(), FORBIDDEN);
    assert_edit_order(&net, &me, &mine, &faults, &rest).await;
}

#[tokio::test]
async fn an_edit_is_refused_for_the_session_then_the_lock_then_the_rest() {
    let net = Net::started(test_app().await).await;
    let logger = net.staff("w3log", "logger").await;
    let check_in = add_check_in(&net.app, &net.owner, &net.session, "W5ABC").await;
    net.lock(&logger, &check_in).await;
    let wrong = json!({ "callsign": "!!", "expectedVersion": 9 });

    // The body is partial, so an edit past the lock would read the log.
    let log = net.break_log().await;
    let answer = net.edit(&net.owner, &check_in, &wrong).await;
    assert_eq!(answer.problem(), "/errors/lock-held");
    net.write_first_event(&log).await;

    net.close().await;
    let answer = net.edit(&net.owner, &check_in, &wrong).await;
    assert_eq!(answer.problem(), CLOSED);
}
