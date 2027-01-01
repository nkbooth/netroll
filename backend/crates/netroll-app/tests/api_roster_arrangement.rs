// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Full-loop API tests for net control's roster arrangement and the precedence
//! reorder that clears it. Real router, real Postgres. Asserts statuses, problem
//! `type` slugs, folded state and the event log, never message prose.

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
    fn uri(&self, verb: &str) -> String {
        format!("/api/net-sessions/{}/{verb}", self.session_id)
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

    async fn order_seq(&self) -> u64 {
        self.summary().await["orderSeq"]
            .as_u64()
            .expect("the owner summary carries orderSeq")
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
            &self.uri("events"),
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

    async fn public_order(&self) -> Vec<String> {
        let (status, body) =
            send_json(self.app.router(), "GET", &self.uri("live"), None, None).await;
        assert_eq!(status, StatusCode::OK);
        callsigns(&body)
    }

    fn ids(&self, indexes: &[usize]) -> Vec<String> {
        indexes.iter().map(|i| self.stations[*i].clone()).collect()
    }

    async fn arrange_as(&self, cookie: &str, body: Value) -> (StatusCode, Value) {
        send_json(
            self.app.router(),
            "PUT",
            &self.uri("roster-order"),
            Some(body),
            Some(cookie),
        )
        .await
    }

    async fn arrange(&self, order: &[usize], expected: u64) -> (StatusCode, Value) {
        self.arrange_as(
            &self.owner,
            json!({ "order": self.ids(order), "expectedOrderSeq": expected }),
        )
        .await
    }

    // Asserts a refused arrangement answered `status`/`slug` and appended nothing.
    async fn assert_refused(&self, cookie: &str, body: Value, status: StatusCode, slug: &str) {
        let before = self.latest_seq().await;
        let (got, problem) = self.arrange_as(cookie, body.clone()).await;
        assert_eq!(got, status, "{body}: {problem}");
        assert_eq!(problem["type"], slug, "{body}");
        assert_eq!(self.latest_seq().await, before, "{body} appended");
    }
}

// --- success ---------------------------------------------------------------------

#[tokio::test]
async fn an_arrangement_sets_the_order_marks_it_arranged_and_moves_the_order_seq() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let summary = net.summary().await;
    assert_eq!(summary["arranged"], false);
    let token = net.order_seq().await;
    assert_eq!(token, summary["latestSeq"].as_u64().expect("latestSeq"));

    let (status, summary) = net.arrange(&[2, 0, 1], token).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(callsigns(&summary), vec!["W1CCC", "W1AAA", "W1BBB"]);
    assert_eq!(summary["arranged"], true);
    assert_eq!(summary["orderSeq"], summary["latestSeq"]);
    assert_eq!(
        net.event_kinds().await.last().map(String::as_str),
        Some("roster.arranged")
    );
    // Both are NCS facts: the public view carries neither.
    let (status, public) = send_json(net.app.router(), "GET", &net.uri("live"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(public.get("orderSeq").is_none(), "{public}");
    assert!(public.get("arranged").is_none(), "{public}");
}

#[tokio::test]
async fn the_same_order_on_an_arranged_roster_answers_200_and_appends_nothing() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let (status, _) = net.arrange(&[1, 0], net.order_seq().await).await;
    assert_eq!(status, StatusCode::OK);
    let before = net.latest_seq().await;
    let token = net.order_seq().await;

    let (status, summary) = net.arrange(&[1, 0], token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["latestSeq"].as_u64(), Some(before));
    assert_eq!(summary["orderSeq"].as_u64(), Some(token));
    assert_eq!(summary["arranged"], true);
    assert_eq!(callsigns(&summary), vec!["W1BBB", "W1AAA"]);
}

#[tokio::test]
async fn an_unrelated_event_between_the_read_and_the_put_does_not_refuse_it() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let token = net.order_seq().await;
    let (status, _) = send_json(
        net.app.router(),
        "PUT",
        &net.uri("net-note"),
        Some(json!({ "note": "QSY at the top of the hour" })),
        Some(&net.owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send_json(
        net.app.router(),
        "PUT",
        &net.uri(&format!("check-ins/{}", net.stations[0])),
        Some(json!({ "callsign": "W1AAA", "precedence": "priority", "expectedVersion": 1 })),
        Some(&net.owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send_json(
        net.app.router(),
        "POST",
        &net.uri("worked-station"),
        Some(json!({ "checkInId": net.stations[1] })),
        Some(&net.owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, summary) = net.arrange(&[1, 0], token).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(callsigns(&summary), vec!["W1BBB", "W1AAA"]);
}

#[tokio::test]
async fn a_granted_net_control_may_arrange() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let ncs = sign_in_consent_callsign(&net.app, "ncs@example.com", "w2bcd").await;
    grant(
        &net.app,
        &net.owner,
        &net.session_id,
        "w2bcd",
        "net-control",
    )
    .await;
    let token = net.order_seq().await;
    let (status, summary) = net
        .arrange_as(
            &ncs,
            json!({ "order": net.ids(&[1, 0]), "expectedOrderSeq": token }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["arranged"], true);
}

#[tokio::test]
async fn precedence_after_an_arrangement_clears_it_and_orders_by_precedence() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let (status, _) = net.arrange(&[2, 1, 0], net.order_seq().await).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send_json(
        net.app.router(),
        "PUT",
        &net.uri(&format!("check-ins/{}", net.stations[0])),
        Some(json!({ "callsign": "W1AAA", "precedence": "emergency", "expectedVersion": 1 })),
        Some(&net.owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, summary) = send_json(
        net.app.router(),
        "POST",
        &net.uri("reorder"),
        Some(json!({ "by": "precedence" })),
        Some(&net.owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["arranged"], false);
    // Emergency first, then the routine tier in the order it stood.
    assert_eq!(callsigns(&summary), vec!["W1AAA", "W1CCC", "W1BBB"]);
}

#[tokio::test]
async fn the_arrangement_survives_worked_sink_an_advance_and_a_new_check_in() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let (status, _) = net.arrange(&[2, 0, 1], net.order_seq().await).await;
    assert_eq!(status, StatusCode::OK);
    let arranged_at = net.event_kinds().await.len();
    let (status, _) = send_json(
        net.app.router(),
        "POST",
        &net.uri("roster-order-mode"),
        Some(json!({ "mode": "worked-sink" })),
        Some(&net.owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for (from, to) in [(None, Some(2)), (Some(2), Some(0))] {
        let roll_seq = net.summary().await["rollSeq"].as_u64().expect("rollSeq");
        let (status, problem) = send_json(
            net.app.router(),
            "POST",
            &net.uri("advance"),
            Some(json!({
                "outcome": "worked",
                "from": from.map(|i: usize| &net.stations[i]),
                "to": to.map(|i: usize| &net.stations[i]),
                "expectedRollSeq": roll_seq
            })),
            Some(&net.owner),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{problem}");
    }
    add_check_in(&net.app, &net.owner, &net.session_id, "W1DDD").await;

    let summary = net.summary().await;
    assert_eq!(summary["arranged"], true);
    assert_eq!(
        callsigns(&summary),
        vec!["W1CCC", "W1AAA", "W1BBB", "W1DDD"],
        "the base is the arrangement plus the newcomer at the end"
    );
    assert_eq!(
        net.public_order().await,
        vec!["W1AAA", "W1BBB", "W1DDD", "W1CCC"],
        "the view sinks the worked station below the newcomer"
    );
    let kinds = net.event_kinds().await;
    let after = &kinds[arranged_at - 1..];
    assert_eq!(after.iter().filter(|k| *k == "roster.arranged").count(), 1);
    assert!(!after.iter().any(|k| k == "roster.reordered"));
}

// --- 400 -----------------------------------------------------------------------------

#[tokio::test]
async fn a_body_serde_rejects_is_a_400() {
    let net = live_net(&["W1AAA"]).await;
    for body in [
        json!({ "order": net.ids(&[0]) }),
        json!({ "order": net.ids(&[0]), "expectedOrderSeq": null }),
        json!({ "order": net.ids(&[0]), "expectedOrderSeq": -1 }),
        json!({ "order": ["not-a-uuid"], "expectedOrderSeq": 0 }),
    ] {
        net.assert_refused(
            &net.owner,
            body,
            StatusCode::BAD_REQUEST,
            "/errors/validation",
        )
        .await;
    }
}

#[tokio::test]
async fn a_duplicate_is_a_400_ahead_of_the_token_and_the_role() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let logger = sign_in_consent_callsign(&net.app, "logger@example.com", "w2bcd").await;
    grant(&net.app, &net.owner, &net.session_id, "w2bcd", "logger").await;
    let token = net.order_seq().await;
    let duplicate = net.ids(&[0, 0, 1]);
    for (cookie, expected) in [
        (&net.owner, token),
        (&net.owner, token + 7),
        (&logger, token),
    ] {
        net.assert_refused(
            cookie,
            json!({ "order": duplicate, "expectedOrderSeq": expected }),
            StatusCode::BAD_REQUEST,
            "/errors/validation",
        )
        .await;
    }
}

#[tokio::test]
async fn an_order_that_is_not_the_roster_is_a_400_behind_a_current_token() {
    let net = live_net(&["W1AAA", "W1BBB", "W1CCC"]).await;
    let token = net.order_seq().await;
    let mut extra = net.ids(&[0, 1, 2]);
    extra.push(uuid::Uuid::now_v7().to_string());
    for order in [net.ids(&[0, 1]), extra] {
        net.assert_refused(
            &net.owner,
            json!({ "order": order, "expectedOrderSeq": token }),
            StatusCode::BAD_REQUEST,
            "/errors/validation",
        )
        .await;
    }

    let (status, _) = send_json(
        net.app.router(),
        "DELETE",
        &net.uri(&format!("check-ins/{}", net.stations[1])),
        Some(json!({ "expectedVersion": 1 })),
        Some(&net.owner),
    )
    .await;
    assert!(status.is_success(), "{status}");
    // Re-read, so the refusal is membership, not staleness.
    let token = net.order_seq().await;
    net.assert_refused(
        &net.owner,
        json!({ "order": net.ids(&[0, 1, 2]), "expectedOrderSeq": token }),
        StatusCode::BAD_REQUEST,
        "/errors/validation",
    )
    .await;
}

// --- 409 -----------------------------------------------------------------------------

#[tokio::test]
async fn a_check_in_between_the_read_and_the_put_is_a_stale_order() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let token = net.order_seq().await;
    add_check_in(&net.app, &net.owner, &net.session_id, "W1CCC").await;
    net.assert_refused(
        &net.owner,
        json!({ "order": net.ids(&[1, 0]), "expectedOrderSeq": token }),
        StatusCode::CONFLICT,
        "/errors/stale-order",
    )
    .await;
}

#[tokio::test]
async fn arranging_a_closed_session_is_409() {
    let net = live_net(&["W1AAA"]).await;
    let token = net.order_seq().await;
    let (status, _) = send_json(
        net.app.router(),
        "POST",
        &net.uri("close"),
        None,
        Some(&net.owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    net.assert_refused(
        &net.owner,
        json!({ "order": net.ids(&[0]), "expectedOrderSeq": token }),
        StatusCode::CONFLICT,
        "/errors/session-already-closed",
    )
    .await;
}

// --- 401 / 403 / 404 ---------------------------------------------------------------

#[tokio::test]
async fn a_logger_and_a_participant_cannot_arrange() {
    let net = live_net(&["W1AAA", "W1BBB"]).await;
    let logger = sign_in_consent_callsign(&net.app, "logger@example.com", "w2bcd").await;
    let participant = sign_in_consent(&net.app, "participant@example.com").await;
    grant(&net.app, &net.owner, &net.session_id, "w2bcd", "logger").await;
    let token = net.order_seq().await;
    for cookie in [&logger, &participant] {
        net.assert_refused(
            cookie,
            json!({ "order": net.ids(&[1, 0]), "expectedOrderSeq": token }),
            StatusCode::FORBIDDEN,
            "/errors/forbidden",
        )
        .await;
    }
}

#[tokio::test]
async fn an_unauthenticated_arrangement_is_401() {
    let net = live_net(&["W1AAA"]).await;
    let (status, _) = send_json(
        net.app.router(),
        "PUT",
        &net.uri("roster-order"),
        Some(json!({ "order": net.ids(&[0]), "expectedOrderSeq": 0 })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn arranging_a_missing_session_is_404_before_403() {
    let net = live_net(&[]).await;
    let participant = sign_in_consent(&net.app, "participant@example.com").await;
    for cookie in [&net.owner, &participant] {
        let (status, problem) = send_json(
            net.app.router(),
            "PUT",
            &format!("/api/net-sessions/{}/roster-order", uuid::Uuid::now_v7()),
            Some(json!({ "order": [], "expectedOrderSeq": 0 })),
            Some(cookie),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(problem["type"], "/errors/net-session-not-found");
    }
}
