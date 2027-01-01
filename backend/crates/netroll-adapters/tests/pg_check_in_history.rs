// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! An account's own check-in history, paged by keyset.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::net_sessions::NetSessionRepo;
use netroll_adapters::pg::session_events::SessionEventLog;
use netroll_domain::admin::{MAX_PAGE_LIMIT, clamp_limit};
use netroll_domain::callsign::parse_callsign;
use netroll_domain::check_in::{
    CheckInSource, StayingStatus, parse_location, parse_name, parse_signal_report,
};
use netroll_domain::ports::live::{AddCheckInOutcome, NewCheckIn, StartOutcome};
use pg_fixtures::{
    check_out_at, migrated_pool, now_millis, sample_connections, sample_fields, seed_account,
    seed_live_session,
};
use sqlx::PgPool;

#[tokio::test]
async fn self_check_ins_returns_only_the_accounts_own_self_check_ins() {
    // The export's "check-in history" means
    // SELF check-ins only. Three checkin.added events:
    // 1. actor = account, source = self -> MUST appear (own check-in).
    // 2. actor = account, source = staff -> MUST NOT appear (account acting as
    // NCS/logger checked in a DIFFERENT station; `actor` is the operator,
    // not the checked-in person — filtering on actor alone would leak this).
    // 3. actor = a different account -> MUST NOT appear.
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let sessions = NetSessionRepo::new(pool.clone());
    let log = SessionEventLog::new(pool.clone());

    let account = seed_account(&pool, "self-checkin@example.com").await;
    let other = seed_account(&pool, "other-op@example.com").await;

    // Session A (owned by the account) — the account's own self check-in lands here.
    let def_a = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            account,
            "tok-self-a",
            now_millis(),
        )
        .await
        .expect("create def a");
    let session_a = match sessions
        .start(&def_a, Some(account), None, now_millis())
        .await
        .expect("start a")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    // Session B — the staff-entered and stranger check-ins land here.
    let def_b = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            account,
            "tok-self-b",
            now_millis(),
        )
        .await
        .expect("create def b");
    let session_b = match sessions
        .start(&def_b, Some(account), None, now_millis())
        .await
        .expect("start b")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };

    let own_call = parse_callsign("N1CCK").expect("valid");
    let report = parse_signal_report("599").expect("valid").expect("some");
    let name = parse_name("Nick").expect("valid").expect("some");
    let location = parse_location("Hartford, CT")
        .expect("valid")
        .expect("some");

    // 1. The account's OWN self check-in.
    let self_at = now_millis();
    let outcome = sessions
        .add_check_in(NewCheckIn {
            session_id: session_a.id,
            callsign: &own_call,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: Some(&report),
            staying: StayingStatus::StayingForComments,
            name: Some(&name),
            location: Some(&location),
            grid: None,
            source: CheckInSource::SelfService,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(account),
            at_millis: self_at,
        })
        .await
        .expect("self check-in");
    assert!(
        matches!(outcome, AddCheckInOutcome::Added(_)),
        "self add succeeds"
    );

    // 2. Account acting as STAFF, logging a DIFFERENT callsign.
    let other_call = parse_callsign("W1AW").expect("valid");
    sessions
        .add_check_in(NewCheckIn {
            session_id: session_b.id,
            callsign: &other_call,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(account),
            at_millis: now_millis(),
        })
        .await
        .expect("staff check-in");

    // 3. A DIFFERENT account's self check-in (never the account's own history).
    let stranger_call = parse_callsign("K2ABC").expect("valid");
    sessions
        .add_check_in(NewCheckIn {
            session_id: session_b.id,
            callsign: &stranger_call,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::SelfService,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(other),
            at_millis: now_millis(),
        })
        .await
        .expect("stranger self check-in");

    let history = log.self_check_ins(account).await.expect("self check-ins");
    assert_eq!(
        history.len(),
        1,
        "exactly one self check-in for the account"
    );
    let row = &history[0];
    assert_eq!(row.session_id, session_a.id);
    assert_eq!(row.net_title, "Sunday Traffic Net");
    assert_eq!(row.callsign.as_str(), "N1CCK");
    assert_eq!(row.signal_report.as_ref().map(|r| r.as_str()), Some("599"));
    assert_eq!(row.staying, StayingStatus::StayingForComments);
    assert_eq!(row.name.as_ref().map(|n| n.as_str()), Some("Nick"));
    assert_eq!(
        row.location.as_ref().map(|l| l.as_str()),
        Some("Hartford, CT")
    );
    assert_eq!(row.checked_in_at_millis, self_at);
}

/// The `checkin.added` event ids of `session`, in append order — the durable
/// row ids `self_check_ins_page` pages over. The append API returns the domain
/// `SessionEvent` (seq/actor/at/body), never the storage row id, so a test that
/// wants to assert on ids has to read them back.
async fn checkin_event_ids(pool: &PgPool, session: uuid::Uuid) -> Vec<uuid::Uuid> {
    sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT id FROM session_events
         WHERE session_id = $1 AND kind = 'checkin.added'
         ORDER BY seq",
    )
    .bind(session)
    .fetch_all(pool)
    .await
    .expect("read checkin event ids")
}

/// Appends a `checkin.added` row STRAIGHT through the pool, bypassing the
/// domain writer — the only way to author a payload the current writer can no
/// longer produce (an older document with no `source` key) or to seed a page's
/// worth of rows cheaply.
async fn insert_raw_checkin(
    pool: &PgPool,
    session: uuid::Uuid,
    seq: i64,
    actor: uuid::Uuid,
    payload: serde_json::Value,
    at_millis: u64,
) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO session_events (id, session_id, seq, kind, payload, actor, created_at)
         VALUES ($1, $2, $3, 'checkin.added', $4, $5, to_timestamp($6::double precision / 1000.0))",
    )
    .bind(id)
    .bind(session)
    .bind(seq)
    .bind(payload)
    .bind(actor)
    .bind(at_millis as i64)
    .execute(pool)
    .await
    .expect("insert raw checkin event");
    id
}

// Self-checks `account` in under `callsign`, at exactly `at_millis`, and
// returns the check-in id.
async fn self_check_in_at(
    pool: &PgPool,
    session: uuid::Uuid,
    account: uuid::Uuid,
    callsign: &str,
    at_millis: u64,
) -> uuid::Uuid {
    let sessions = NetSessionRepo::new(pool.clone());
    let call = parse_callsign(callsign).expect("valid callsign");
    let check_in_id = uuid::Uuid::now_v7();
    let outcome = sessions
        .add_check_in(NewCheckIn {
            session_id: session,
            callsign: &call,
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::SelfService,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(account),
            at_millis,
        })
        .await
        .expect("self check-in");
    assert!(matches!(outcome, AddCheckInOutcome::Added(_)));
    check_in_id
}

#[tokio::test]
async fn self_check_ins_page_returns_only_the_callers_own_rows() {
    // THE PRIVACY TEST. TWO accounts self-check into the SAME
    // session, interleaved, and account A also STAFF-enters account B's callsign.
    // A one-account version of this test passes against a query with no `actor`
    // predicate at all, which is exactly the bug this forbids.
    let (_database, pool) = migrated_pool().await;
    let log = SessionEventLog::new(pool.clone());
    let sessions = NetSessionRepo::new(pool.clone());

    let a = seed_account(&pool, "history-a@example.com").await;
    let b = seed_account(&pool, "history-b@example.com").await;
    let session = seed_live_session(&pool, a, "tok-hist-shared").await;

    let base = now_millis();
    // 0: A's own self check-in.
    let a_first_check_in = self_check_in_at(&pool, session.id, a, "N1CCK", base + 10).await;
    // 1: B's own self check-in, in the SAME session.
    self_check_in_at(&pool, session.id, b, "K2ABC", base + 20).await;
    // 2: A, acting as staff, logs B's callsign from the radio. `actor` is A, but
    // this is NOT A's check-in — and it is not B's either (no account link).
    let bs_call = parse_callsign("K2ABC").expect("valid");
    sessions
        .add_check_in(NewCheckIn {
            session_id: session.id,
            callsign: &bs_call,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(a),
            at_millis: base + 30,
        })
        .await
        .expect("staff check-in");
    // 3: A's second self check-in, after checking out of the first.
    check_out_at(&pool, session.id, a, a_first_check_in, base + 35).await;
    self_check_in_at(&pool, session.id, a, "N1CCK", base + 40).await;

    let ids = checkin_event_ids(&pool, session.id).await;
    let (a_first, b_own, a_staff_of_b, a_second) = (ids[0], ids[1], ids[2], ids[3]);

    let a_page = log
        .self_check_ins_page(a, 50, None)
        .await
        .expect("A's history");
    let a_ids: Vec<uuid::Uuid> = a_page.rows.iter().map(|r| r.id).collect();
    assert_eq!(
        a_ids,
        vec![a_second, a_first],
        "A sees exactly its own two self check-ins, newest first"
    );
    assert!(
        !a_ids.contains(&b_own),
        "another account's self check-in must never appear"
    );
    assert!(
        !a_ids.contains(&a_staff_of_b),
        "a staff-entered add A authored is not A's own check-in history"
    );

    let b_page = log
        .self_check_ins_page(b, 50, None)
        .await
        .expect("B's history");
    let b_ids: Vec<uuid::Uuid> = b_page.rows.iter().map(|r| r.id).collect();
    assert_eq!(b_ids, vec![b_own], "B sees exactly its own self check-in");
    assert!(
        !b_ids.contains(&a_staff_of_b),
        "a staff-entered add of B's callsign is not B's history (no account link)"
    );

    // The mirror holds under a limit=1 walk too: a leak that only shows on page
    // two is exactly what a single-page assertion misses.
    let mut walked = Vec::new();
    let mut cursor = None;
    loop {
        let page = log
            .self_check_ins_page(a, 1, cursor)
            .await
            .expect("A's paged history");
        walked.extend(page.rows.iter().map(|r| r.id));
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(walked, vec![a_second, a_first]);
}

#[tokio::test]
async fn self_check_ins_page_walks_every_row_exactly_once_newest_first() {
    // The keyset walk is total. Five self check-ins, TWO of
    // which share an identical `created_at` — and the fixture is built so that
    // shared pair straddles the limit=2 page edge, which the walk asserts
    // directly rather than assuming. A `created_at`-only cursor skips or repeats
    // a row there; `(created_at, id)` does not.
    let (_database, pool) = migrated_pool().await;
    let log = SessionEventLog::new(pool.clone());

    let account = seed_account(&pool, "walker@example.com").await;
    let session_a = seed_live_session(&pool, account, "tok-walk-a").await;
    let session_b = seed_live_session(&pool, account, "tok-walk-b").await;

    let base = now_millis();
    // Appended oldest-first; the two `base + 30` rows are the tie. The account
    // checks out before each return to a session it is still in.
    let a_first = self_check_in_at(&pool, session_a.id, account, "N1CCK", base + 10).await;
    let b_first = self_check_in_at(&pool, session_b.id, account, "N1CCK", base + 20).await;
    check_out_at(&pool, session_a.id, account, a_first, base + 25).await;
    check_out_at(&pool, session_b.id, account, b_first, base + 25).await;
    let a_second = self_check_in_at(&pool, session_a.id, account, "N1CCK", base + 30).await;
    self_check_in_at(&pool, session_b.id, account, "N1CCK", base + 30).await;
    check_out_at(&pool, session_a.id, account, a_second, base + 35).await;
    self_check_in_at(&pool, session_a.id, account, "N1CCK", base + 40).await;

    let seeded: std::collections::HashSet<uuid::Uuid> = checkin_event_ids(&pool, session_a.id)
        .await
        .into_iter()
        .chain(checkin_event_ids(&pool, session_b.id).await)
        .collect();
    assert_eq!(seeded.len(), 5);

    let first = log
        .self_check_ins_page(account, 2, None)
        .await
        .expect("page 1");
    assert_eq!(first.rows.len(), 2);
    let resume = first.next.expect("a second page exists");
    let second = log
        .self_check_ins_page(account, 2, Some(resume))
        .await
        .expect("page 2");
    assert_eq!(second.rows.len(), 2);
    // THE FIXTURE'S OWN PRECONDITION: the tie really does straddle this edge.
    assert_eq!(
        first.rows[1].checked_in_at_millis, second.rows[0].checked_in_at_millis,
        "page 1's last row and page 2's first row must share a created_at, \
         or this test proves nothing about a shared-timestamp boundary"
    );

    // Walk to exhaustion from the top and assert totality + strict ordering.
    let mut walked: Vec<(u64, uuid::Uuid)> = Vec::new();
    let mut cursor = None;
    loop {
        let page = log
            .self_check_ins_page(account, 2, cursor)
            .await
            .expect("walk page");
        walked.extend(page.rows.iter().map(|r| (r.checked_in_at_millis, r.id)));
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    let walked_ids: std::collections::HashSet<uuid::Uuid> =
        walked.iter().map(|(_, id)| *id).collect();
    assert_eq!(walked.len(), 5, "no duplicates and no gaps");
    assert_eq!(walked_ids, seeded, "exactly the seeded rows");
    for pair in walked.windows(2) {
        assert!(
            pair[0] > pair[1],
            "strictly newest-first by (created_at, id): {pair:?}"
        );
    }
}

#[tokio::test]
async fn a_pre_4_9_payload_with_no_source_key_is_not_returned() {
    // THE SQL/RUST AGREEMENT TEST. The `source` discard moved
    // from Rust into SQL, and the two must answer identically for a HISTORICAL
    // payload with no `source` key: in Rust an absent key folds to
    // `CheckInSource::Staff` (excluded); in SQL `payload->>'source'` is NULL and
    // `NULL = 'self'` is not true (excluded). If `default_source_token` ever
    // changed, this test is what catches the divergence.
    let (_database, pool) = migrated_pool().await;
    let log = SessionEventLog::new(pool.clone());

    let account = seed_account(&pool, "historical@example.com").await;
    let session = seed_live_session(&pool, account, "tok-historical").await;

    let sourceless = insert_raw_checkin(
        &pool,
        session.id,
        900,
        account,
        serde_json::json!({
            "checkInId": uuid::Uuid::now_v7().to_string(),
            "callsign": "W1AW",
            "staying": "in-and-out",
        }),
        now_millis(),
    )
    .await;

    let page = log
        .self_check_ins_page(account, 50, None)
        .await
        .expect("paged history");
    assert!(
        !page.rows.iter().any(|r| r.id == sourceless),
        "a payload with no `source` key is not a self check-in"
    );
    assert!(page.rows.is_empty(), "it was the only seeded row");

    // unbounded export read reaches the same verdict on the same row.
    let exported = log.self_check_ins(account).await.expect("export history");
    assert!(
        exported.is_empty(),
        "the SQL predicate and the Rust discard must agree on this row"
    );
}

#[tokio::test]
async fn self_check_ins_page_clamps_an_oversized_limit() {
    // A caller asking for the world gets MAX_PAGE_LIMIT and a
    // cursor, never the whole history in one response.
    let (_database, pool) = migrated_pool().await;
    let log = SessionEventLog::new(pool.clone());

    let account = seed_account(&pool, "oversized@example.com").await;
    let session = seed_live_session(&pool, account, "tok-oversized").await;

    let base = now_millis();
    for i in 0..(MAX_PAGE_LIMIT + 1) {
        insert_raw_checkin(
            &pool,
            session.id,
            1_000 + i as i64,
            account,
            serde_json::json!({
                "checkInId": uuid::Uuid::now_v7().to_string(),
                "callsign": "W1AW",
                "staying": "in-and-out",
                "source": "self",
            }),
            base + i as u64,
        )
        .await;
    }

    let page = log
        .self_check_ins_page(account, clamp_limit(Some(99_999)), None)
        .await
        .expect("clamped page");
    assert_eq!(page.rows.len(), MAX_PAGE_LIMIT);
    assert!(page.next.is_some(), "a further page is offered");
}
