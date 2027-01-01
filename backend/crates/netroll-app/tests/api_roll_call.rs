// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for the roll-call commands (Advance, Back, Start round)
//! and the worked-station endpoint's optional stale check. Real router, real
//! Postgres. Asserts statuses, problem `type` slugs, folded state and the event
//! log, never message prose.

mod support;

use axum::http::StatusCode;
use serde_json::{Value, json};
use support::accounts::{sign_in_consent, sign_in_consent_callsign};
use support::app::{TestApp, test_app};
use support::http::send_json;
use support::nets::{add_check_in, create_net, grant, start_session};

fn callsigns(snapshot: &Value) -> Vec<String> {
    snapshot["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .map(|e| e["callsign"].as_str().expect("callsign").to_owned())
        .collect()
}

fn entry<'a>(summary: &'a Value, check_in_id: &str) -> &'a Value {
    summary["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .find(|e| e["checkInId"] == check_in_id)
        .expect("the entry")
}

// --- roll-call helpers -------------------------------------------------------

// An owner signed in, a live session, and stations checked in, in order.
struct Net {
    app: TestApp,
    owner: String,
    session_id: String,
    stations: Vec<String>,
}

async fn live_net(calls: &[&str]) -> Net {
    let app = test_app().await;
    let owner = sign_in_consent_callsign(&app, "owner@example.com", "w1aw").await;
    let definition_id = create_net(&app, &owner).await;
    let session_id = start_session(&app, &owner, &definition_id).await;
    let mut stations = Vec::new();
    for call in calls {
        stations.push(add_check_in(&app, &owner, &session_id, call).await);
    }
    Net {
        app,
        owner,
        session_id,
        stations,
    }
}

impl Net {
    async fn post_as(&self, cookie: &str, verb: &str, body: Value) -> (StatusCode, Value) {
        send_json(
            self.app.router(),
            "POST",
            &format!("/api/net-sessions/{}/{verb}", self.session_id),
            Some(body),
            Some(cookie),
        )
        .await
    }

    async fn post(&self, verb: &str, body: Value) -> (StatusCode, Value) {
        self.post_as(&self.owner, verb, body).await
    }

    async fn summary(&self) -> Value {
        let (status, body) = send_json(
            self.app.router(),
            "GET",
            &format!("/api/net-sessions/{}", self.session_id),
            None,
            Some(&self.owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        body
    }

    async fn roll_seq(&self) -> u64 {
        self.summary().await["rollSeq"]
            .as_u64()
            .expect("the owner summary carries rollSeq")
    }

    async fn latest_seq(&self) -> u64 {
        self.summary().await["latestSeq"]
            .as_u64()
            .expect("latestSeq")
    }

    async fn event_kinds(&self) -> Vec<String> {
        let (status, body) = send_json(
            self.app.router(),
            "GET",
            &format!("/api/net-sessions/{}/events", self.session_id),
            None,
            Some(&self.owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        body.as_array()
            .expect("events")
            .iter()
            .map(|e| e["kind"].as_str().expect("kind").to_owned())
            .collect()
    }

    async fn owner_order(&self) -> Vec<String> {
        callsigns(&self.summary().await)
    }

    // The account-less snapshot: the surface that serves the worked-sink view.
    async fn public_order(&self) -> Vec<String> {
        let (status, body) = send_json(
            self.app.router(),
            "GET",
            &format!("/api/net-sessions/{}/live", self.session_id),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        callsigns(&body)
    }

    async fn advance_worked(&self, from: Option<usize>, to: Option<usize>) {
        let expected = self.roll_seq().await;
        let (status, _) = self
            .post(
                "advance",
                json!({
                    "outcome": "worked",
                    "from": from.map(|i| &self.stations[i]),
                    "to": to.map(|i| &self.stations[i]),
                    "expectedRollSeq": expected
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
    }

    // Advances from nobody onto `station`, so the cursor is set.
    async fn work(&self, station: usize) {
        let expected = self.roll_seq().await;
        let (status, _) = self
            .post(
                "advance",
                json!({
                    "outcome": "worked",
                    "from": null,
                    "to": self.stations[station],
                    "expectedRollSeq": expected
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
    }

    // Asserts a refused request answered `status`/`slug` and appended nothing.
    async fn assert_refused(&self, verb: &str, body: Value, status: StatusCode, slug: &str) {
        let before = self.latest_seq().await;
        let (got, problem) = self.post(verb, body.clone()).await;
        assert_eq!(got, status, "{verb} {body}: {problem}");
        assert_eq!(problem["type"], slug, "{verb} {body}");
        assert_eq!(self.latest_seq().await, before, "{verb} {body} appended");
    }
}

// --- success paths ------------------------------------------------------------

#[tokio::test]
async fn an_advance_marks_the_station_left_moves_on_and_moves_the_roll_seq() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let (a, b) = (&net.stations[0], &net.stations[1]);
    assert_eq!(net.roll_seq().await, 0);

    let (status, summary) = net
        .post(
            "advance",
            json!({ "outcome": "worked", "to": a, "expectedRollSeq": 0 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["workingCheckInId"], a.as_str());
    assert_eq!(summary["rollSeq"], summary["latestSeq"]);
    assert_eq!(entry(&summary, a)["outcome"], "none");

    let expected = summary["rollSeq"].as_u64().expect("rollSeq");
    let (status, summary) = net
        .post(
            "advance",
            json!({ "outcome": "no-answer", "from": a, "to": b, "expectedRollSeq": expected }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["workingCheckInId"], b.as_str());
    assert_eq!(entry(&summary, a)["outcome"], "no-answer");
    assert_eq!(entry(&summary, a)["attempts"], 1);
    assert_eq!(summary["rollSeq"], summary["latestSeq"]);
    assert_eq!(
        summary["rollSeq"].as_u64().expect("rollSeq"),
        expected + 2,
        "outcome-set then cursor.moved"
    );
    let kinds = net.event_kinds().await;
    assert_eq!(
        kinds[kinds.len() - 2..].to_vec(),
        vec!["station.outcome-set", "cursor.moved"]
    );
}

#[tokio::test]
async fn a_back_restores_the_outcome_and_the_cursor() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let (a, b) = (&net.stations[0], &net.stations[1]);
    net.work(0).await;
    let expected = net.roll_seq().await;
    let (status, _) = net
        .post(
            "advance",
            json!({ "outcome": "worked", "from": a, "to": b, "expectedRollSeq": expected }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let expected = net.roll_seq().await;
    let (status, summary) = net
        .post(
            "back",
            json!({
                "to": a,
                "restore": { "outcome": "none", "attempts": 0 },
                "expectedRollSeq": expected
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["workingCheckInId"], a.as_str());
    assert_eq!(entry(&summary, a)["outcome"], "none");
    assert_eq!(summary["rollSeq"].as_u64().expect("rollSeq"), expected + 2);
}

#[tokio::test]
async fn start_round_starts_the_next_round() {
    let net = live_net(&["W1AAA"]).await;
    let a = &net.stations[0];
    net.work(0).await;
    let expected = net.roll_seq().await;
    let (status, summary) = net
        .post(
            "advance",
            json!({ "outcome": "worked", "from": a, "to": null, "expectedRollSeq": expected }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(summary["workingCheckInId"].is_null());

    let expected = summary["rollSeq"].as_u64().expect("rollSeq");
    let (status, summary) = net
        .post("start-round", json!({ "expectedRollSeq": expected }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["round"], 2);
    assert_eq!(entry(&summary, a)["outcome"], "none");
    assert_eq!(entry(&summary, a)["worked"], true);
    assert_eq!(summary["rollSeq"].as_u64().expect("rollSeq"), expected + 1);
}

// --- 400: the shape ------------------------------------------------------------

#[tokio::test]
async fn a_missing_or_null_expected_roll_seq_is_a_400_on_every_command() {
    let net = live_net(&["W1AAA"]).await;
    let a = &net.stations[0];
    for (verb, body) in [
        ("advance", json!({ "outcome": "worked", "to": a })),
        (
            "back",
            json!({ "to": a, "restore": { "outcome": "none", "attempts": 0 } }),
        ),
        ("start-round", json!({})),
    ] {
        net.assert_refused(
            verb,
            body.clone(),
            StatusCode::BAD_REQUEST,
            "/errors/validation",
        )
        .await;
        let mut with_null = body;
        with_null["expectedRollSeq"] = Value::Null;
        net.assert_refused(
            verb,
            with_null,
            StatusCode::BAD_REQUEST,
            "/errors/validation",
        )
        .await;
    }
}

#[tokio::test]
async fn a_negative_or_fractional_expected_roll_seq_is_a_400() {
    let net = live_net(&["W1AAA"]).await;
    for value in [json!(-1), json!(1.5), json!("0")] {
        net.assert_refused(
            "start-round",
            json!({ "expectedRollSeq": value }),
            StatusCode::BAD_REQUEST,
            "/errors/validation",
        )
        .await;
    }
}

#[tokio::test]
async fn each_shape_refusal_is_a_400_and_appends_nothing() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let a = &net.stations[0];
    net.work(0).await;
    let seq = net.roll_seq().await;
    let back = |outcome: &str, attempts: u64| {
        json!({
            "to": a,
            "restore": { "outcome": outcome, "attempts": attempts },
            "expectedRollSeq": seq
        })
    };
    for (verb, body) in [
        (
            "advance",
            json!({ "outcome": "worked", "expectedRollSeq": seq }),
        ),
        (
            "advance",
            json!({ "outcome": "worked", "from": null, "to": null, "expectedRollSeq": seq }),
        ),
        (
            "advance",
            json!({ "outcome": "worked", "from": a, "to": a, "expectedRollSeq": seq }),
        ),
        (
            "advance",
            json!({ "outcome": "skipped", "from": a, "expectedRollSeq": seq }),
        ),
        ("back", back("no-answer", 0)),
        ("back", back("worked", 1)),
        ("back", back("none", 1)),
        ("back", back("skipped", 0)),
        ("back", back("no-answer", 256)),
    ] {
        net.assert_refused(verb, body, StatusCode::BAD_REQUEST, "/errors/validation")
            .await;
    }
}

// --- 401 / 403 / 404 ---------------------------------------------------------------

#[tokio::test]
async fn a_logger_and_a_participant_cannot_run_the_roll_call() {
    let net = live_net(&["W1AAA"]).await;
    let logger = sign_in_consent_callsign(&net.app, "logger@example.com", "w2bcd").await;
    let participant = sign_in_consent(&net.app, "participant@example.com").await;
    grant(&net.app, &net.owner, &net.session_id, "w2bcd", "logger").await;
    let a = &net.stations[0];
    let before = net.latest_seq().await;
    for cookie in [&logger, &participant] {
        for (verb, body) in [
            (
                "advance",
                json!({ "outcome": "worked", "to": a, "expectedRollSeq": 0 }),
            ),
            (
                "back",
                json!({
                    "to": a,
                    "restore": { "outcome": "none", "attempts": 0 },
                    "expectedRollSeq": 0
                }),
            ),
            ("start-round", json!({ "expectedRollSeq": 0 })),
        ] {
            let (status, problem) = net.post_as(cookie, verb, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{verb}");
            assert_eq!(problem["type"], "/errors/forbidden", "{verb}");
        }
    }
    assert_eq!(net.latest_seq().await, before);
}

#[tokio::test]
async fn an_unauthenticated_roll_call_command_is_401() {
    let net = live_net(&[]).await;
    let (status, _) = send_json(
        net.app.router(),
        "POST",
        &format!("/api/net-sessions/{}/start-round", net.session_id),
        Some(json!({ "expectedRollSeq": 0 })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_roll_call_command_on_a_missing_session_is_404_before_403() {
    let app = test_app().await;
    let stranger = sign_in_consent(&app, "stranger@example.com").await;
    let missing = uuid::Uuid::now_v7();
    for verb in ["advance", "back", "start-round"] {
        let body = match verb {
            "advance" => json!({ "outcome": "worked", "to": missing, "expectedRollSeq": 0 }),
            "back" => json!({
                "to": missing,
                "restore": { "outcome": "none", "attempts": 0 },
                "expectedRollSeq": 0
            }),
            _ => json!({ "expectedRollSeq": 0 }),
        };
        let (status, problem) = send_json(
            app.router(),
            "POST",
            &format!("/api/net-sessions/{missing}/{verb}"),
            Some(body),
            Some(&stranger),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{verb}");
        assert_eq!(problem["type"], "/errors/net-session-not-found", "{verb}");
    }
}

// --- 409 ------------------------------------------------------------------------------

#[tokio::test]
async fn a_roll_call_command_on_a_closed_session_is_409() {
    let net = live_net(&["W1AAA"]).await;
    let (status, _) = send_json(
        net.app.router(),
        "POST",
        &format!("/api/net-sessions/{}/close", net.session_id),
        None,
        Some(&net.owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let a = &net.stations[0];
    let seq = net.roll_seq().await;
    for (verb, body) in [
        (
            "advance",
            json!({ "outcome": "worked", "to": a, "expectedRollSeq": seq }),
        ),
        (
            "back",
            json!({
                "to": a,
                "restore": { "outcome": "none", "attempts": 0 },
                "expectedRollSeq": seq
            }),
        ),
        ("start-round", json!({ "expectedRollSeq": seq })),
    ] {
        net.assert_refused(
            verb,
            body,
            StatusCode::CONFLICT,
            "/errors/session-already-closed",
        )
        .await;
    }
}

#[tokio::test]
async fn each_conflict_is_a_409_with_its_slug_and_appends_nothing() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let (a, b, c) = (&net.stations[0], &net.stations[1], &net.stations[2]);
    net.work(0).await;
    // Remove C, so a removed station can be named.
    let version = entry(&net.summary().await, c)["version"].clone();
    let (status, _) = send_json(
        net.app.router(),
        "DELETE",
        &format!("/api/net-sessions/{}/check-ins/{c}", net.session_id),
        Some(json!({ "expectedVersion": version })),
        Some(&net.owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "remove C");
    let seq = net.roll_seq().await;
    let none = json!({ "outcome": "none", "attempts": 0 });

    for (verb, body, slug) in [
        (
            "advance",
            json!({ "outcome": "worked", "from": a, "to": b, "expectedRollSeq": seq - 1 }),
            "/errors/stale-cursor",
        ),
        (
            "back",
            json!({ "to": a, "restore": none, "expectedRollSeq": seq + 1 }),
            "/errors/stale-cursor",
        ),
        (
            "start-round",
            json!({ "expectedRollSeq": seq - 1 }),
            "/errors/stale-cursor",
        ),
        (
            "advance",
            json!({ "outcome": "worked", "from": a, "to": c, "expectedRollSeq": seq }),
            "/errors/station-gone",
        ),
        (
            "back",
            json!({ "to": c, "restore": none, "expectedRollSeq": seq }),
            "/errors/station-gone",
        ),
        (
            "advance",
            json!({ "outcome": "worked", "from": b, "to": a, "expectedRollSeq": seq }),
            "/errors/stale-cursor",
        ),
        (
            "advance",
            json!({ "outcome": "worked", "to": b, "expectedRollSeq": seq }),
            "/errors/stale-cursor",
        ),
        (
            "start-round",
            json!({ "expectedRollSeq": seq }),
            "/errors/cursor-set",
        ),
    ] {
        net.assert_refused(verb, body, StatusCode::CONFLICT, slug)
            .await;
    }
}

// --- worked-station's optional token --------------------------------------------------

#[tokio::test]
async fn worked_station_with_a_matching_token_behaves_as_without_it() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let a = &net.stations[0];
    let seq = net.roll_seq().await;
    let (status, summary) = net
        .post(
            "worked-station",
            json!({ "checkInId": a, "expectedRollSeq": seq }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["workingCheckInId"], a.as_str());
    assert_eq!(summary["rollSeq"], summary["latestSeq"]);
}

#[tokio::test]
async fn worked_station_with_a_stale_token_is_409_even_when_already_there() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let a = &net.stations[0];
    let (status, _) = net.post("worked-station", json!({ "checkInId": a })).await;
    assert_eq!(status, StatusCode::OK);
    let stale = net.roll_seq().await - 1;
    for target in [json!(a), json!(uuid::Uuid::now_v7()), json!(null)] {
        net.assert_refused(
            "worked-station",
            json!({ "checkInId": target, "expectedRollSeq": stale }),
            StatusCode::CONFLICT,
            "/errors/stale-cursor",
        )
        .await;
    }
}

// --- worked-sink ------------------------------------------------------------------------

#[tokio::test]
async fn an_advance_under_worked_sink_appends_exactly_its_plan_and_no_reorder() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let (a, b) = (&net.stations[0], &net.stations[1]);
    let (status, _) = net
        .post("roster-order-mode", json!({ "mode": "worked-sink" }))
        .await;
    assert_eq!(status, StatusCode::OK);
    net.work(0).await;
    let before = net.event_kinds().await.len();
    let expected = net.roll_seq().await;
    let (status, summary) = net
        .post(
            "advance",
            json!({ "outcome": "worked", "from": a, "to": b, "expectedRollSeq": expected }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        net.event_kinds().await[before..].to_vec(),
        vec!["station.outcome-set", "cursor.moved"]
    );
    let order: Vec<&str> = summary["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .map(|e| e["callsign"].as_str().expect("callsign"))
        .collect();
    assert_eq!(order, vec!["W1AAA", "W1BBB", "W1CCC"], "A stays put");
}

#[tokio::test]
async fn the_commands_after_an_advance_under_worked_sink_sink_nothing() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let (status, _) = net
        .post("roster-order-mode", json!({ "mode": "worked-sink" }))
        .await;
    assert_eq!(status, StatusCode::OK);
    net.work(0).await;
    net.advance_worked(Some(0), Some(1)).await;
    let before = net.event_kinds().await.len();

    add_check_in(&net.app, &net.owner, &net.session_id, "W1DDD").await;
    let (status, _) = net
        .post("worked-station", json!({ "checkInId": net.stations[2] }))
        .await;
    assert_eq!(status, StatusCode::OK);
    for mode in ["manual", "worked-sink"] {
        let (status, _) = net.post("roster-order-mode", json!({ "mode": mode })).await;
        assert_eq!(status, StatusCode::OK);
    }

    assert_eq!(
        net.event_kinds().await[before..].to_vec(),
        vec![
            "checkin.added",
            "station.worked-set",
            "roster.order-mode-set",
            "roster.order-mode-set"
        ]
    );
    assert_eq!(
        net.owner_order().await,
        vec!["W1AAA", "W1BBB", "W1CCC", "W1DDD"],
        "the Advance-worked station keeps its base slot"
    );
    assert_eq!(
        net.public_order().await,
        vec!["W1CCC", "W1DDD", "W1AAA", "W1BBB"],
        "the view sinks A and B below the cursor's station and the late arrival"
    );
}

#[tokio::test]
async fn a_new_round_under_worked_sink_starts_in_check_in_order() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let (status, _) = net
        .post("roster-order-mode", json!({ "mode": "worked-sink" }))
        .await;
    assert_eq!(status, StatusCode::OK);
    net.work(0).await;
    net.advance_worked(Some(0), Some(2)).await;
    net.advance_worked(Some(2), None).await;
    assert_eq!(net.public_order().await, vec!["W1BBB", "W1AAA", "W1CCC"]);
    assert_eq!(net.owner_order().await, vec!["W1AAA", "W1BBB", "W1CCC"]);

    let expected = net.roll_seq().await;
    let (status, _) = net
        .post("start-round", json!({ "expectedRollSeq": expected }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(net.public_order().await, vec!["W1AAA", "W1BBB", "W1CCC"]);
    assert_eq!(net.owner_order().await, vec!["W1AAA", "W1BBB", "W1CCC"]);
}

#[tokio::test]
async fn a_back_under_worked_sink_returns_the_station_to_its_slot() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let (status, _) = net
        .post("roster-order-mode", json!({ "mode": "worked-sink" }))
        .await;
    assert_eq!(status, StatusCode::OK);
    net.work(0).await;
    let before_advance = net.public_order().await;
    assert_eq!(before_advance, vec!["W1AAA", "W1BBB", "W1CCC"]);

    net.advance_worked(Some(0), Some(1)).await;
    assert_eq!(net.public_order().await, vec!["W1BBB", "W1CCC", "W1AAA"]);
    assert_eq!(net.owner_order().await, vec!["W1AAA", "W1BBB", "W1CCC"]);

    let expected = net.roll_seq().await;
    let (status, _) = net
        .post(
            "back",
            json!({
                "to": net.stations[0],
                "restore": { "outcome": "none", "attempts": 0 },
                "expectedRollSeq": expected
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(net.public_order().await, before_advance);
    assert_eq!(net.owner_order().await, vec!["W1AAA", "W1BBB", "W1CCC"]);
}

// --- the next station on the snapshots -------------------------------------------

impl Net {
    async fn public_view(&self) -> Value {
        let (status, body) = send_json(
            self.app.router(),
            "GET",
            &format!("/api/net-sessions/{}/live", self.session_id),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        body
    }

    async fn close(&self) -> Value {
        let (status, body) = send_json(
            self.app.router(),
            "POST",
            &format!("/api/net-sessions/{}/close", self.session_id),
            None,
            Some(&self.owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        body
    }
}

#[tokio::test]
async fn the_owner_summary_and_the_public_view_carry_the_same_next() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let summary = net.summary().await;
    let public = net.public_view().await;
    assert_eq!(summary["next"], net.stations[0].as_str());
    assert_eq!(public["next"], summary["next"]);
    assert_eq!(summary["roundComplete"], false);
    let public_keys = public.as_object().expect("public view object");
    assert!(
        !public_keys.contains_key("roundComplete"),
        "roundComplete is owner-only"
    );
}

#[tokio::test]
async fn an_advance_moves_the_next_on_the_command_response_and_the_summary() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let (status, response) = net
        .post(
            "advance",
            json!({ "outcome": "worked", "to": net.stations[0], "expectedRollSeq": 0 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["next"], net.stations[1].as_str());
    assert_eq!(net.summary().await["next"], net.stations[1].as_str());
}

#[tokio::test]
async fn the_end_of_a_round_is_round_complete_with_no_next() {
    let net = live_net(&["W1AAA"]).await;
    let a = &net.stations[0];
    net.work(0).await;
    let summary = net.summary().await;
    assert!(
        summary["next"].is_null(),
        "the cursor holds the only station"
    );
    assert_eq!(summary["roundComplete"], false);

    let expected = net.roll_seq().await;
    let (status, summary) = net
        .post(
            "advance",
            json!({ "outcome": "worked", "from": a, "to": null, "expectedRollSeq": expected }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["roundComplete"], true);
    let keys = summary.as_object().expect("summary object");
    assert!(
        keys.contains_key("next") && summary["next"].is_null(),
        "next is present-null"
    );
}

#[tokio::test]
async fn a_closed_session_has_no_next() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    assert_eq!(net.summary().await["next"], net.stations[0].as_str());
    let closed = net.close().await;
    assert!(closed["next"].is_null());
    assert_eq!(closed["roundComplete"], false);
    assert!(net.summary().await["next"].is_null());
    assert!(net.public_view().await["next"].is_null());
}
