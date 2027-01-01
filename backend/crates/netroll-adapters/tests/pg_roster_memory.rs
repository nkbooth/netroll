// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! What a net remembers of the stations that checked in before.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::roster_memory::RosterMemoryRepo;
use netroll_domain::callsign::parse_callsign;
use netroll_domain::check_in::{
    CheckInSource, Precedence, StayingStatus, parse_location, parse_name,
};
use netroll_domain::ports::live::{
    AddCheckInOutcome, CheckInEdit, EditCheckInOutcome, NewCheckIn, StartOutcome,
};
use pg_fixtures::{
    migrated_pool, now_millis, sample_connections, sample_fields, seed_account, seed_definition,
};

#[tokio::test]
async fn roster_memory_upsert_is_last_write_wins_recency_and_coalesce_keeps_last_non_null() {
    // The projection upsert keys on (definition_id,
    // callsign); a later callsign-only add never erases a remembered name
    // (COALESCE-keep-last-non-null), last_seen_at is last-write-wins recency,
    // and check_in_count bumps on each upsert.
    let (_database, pool) = migrated_pool().await;
    let (_sessions, _log, definition) = seed_definition(&pool, "roster-mem@example.com").await;
    let repo = RosterMemoryRepo::new(pool.clone());

    // A miss is None.
    assert_eq!(
        repo.lookup(definition.id, "W1AW").await.expect("lookup"),
        None
    );

    // First upsert: full identity recorded.
    repo.upsert(
        definition.id,
        "W1AW",
        Some("Maria"),
        Some("Hartford, CT"),
        1_000,
    )
    .await
    .expect("insert");
    let first = repo
        .lookup(definition.id, "W1AW")
        .await
        .expect("lookup")
        .expect("present");
    assert_eq!(first.name.as_deref(), Some("Maria"));
    assert_eq!(first.location.as_deref(), Some("Hartford, CT"));

    // A later callsign-only add (name/location None) must NOT erase the
    // remembered name/location (COALESCE-keep-last-non-null).
    repo.upsert(definition.id, "W1AW", None, None, 2_000)
        .await
        .expect("callsign-only update");
    let kept = repo
        .lookup(definition.id, "W1AW")
        .await
        .expect("lookup")
        .expect("present");
    assert_eq!(kept.name.as_deref(), Some("Maria"), "name is NOT erased");
    assert_eq!(
        kept.location.as_deref(),
        Some("Hartford, CT"),
        "location is NOT erased"
    );

    // A later add carrying a NEW name overwrites (last-write-wins on the
    // supplied value); an absent location is still kept.
    repo.upsert(definition.id, "W1AW", Some("Maria K."), None, 3_000)
        .await
        .expect("named update");
    let updated = repo
        .lookup(definition.id, "W1AW")
        .await
        .expect("lookup")
        .expect("present");
    assert_eq!(updated.name.as_deref(), Some("Maria K."));
    assert_eq!(updated.location.as_deref(), Some("Hartford, CT"));

    // check_in_count bumped once per upsert (3 upserts → 3), and last_seen_at is
    // the most recent event's instant.
    let (count, last_seen): (i64, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT check_in_count, last_seen_at FROM net_definition_roster
         WHERE definition_id = $1 AND callsign = $2",
    )
    .bind(definition.id)
    .bind("W1AW")
    .fetch_one(&pool)
    .await
    .expect("read metadata");
    assert_eq!(count, 3, "check_in_count bumps once per upsert");
    assert_eq!(
        last_seen.timestamp_millis(),
        3_000,
        "recency is last-write-wins"
    );
}

#[tokio::test]
async fn roster_memory_is_scoped_to_exactly_one_definition() {
    // A callsign remembered on definition A never appears
    // for definition B — the (definition_id, callsign) key is the scope, a
    // correctness and privacy boundary.
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let owner = seed_account(&pool, "two-defs@example.com").await;
    let def_a = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-def-a",
            now_millis(),
        )
        .await
        .expect("definition A");
    let def_b = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-def-b",
            now_millis(),
        )
        .await
        .expect("definition B");
    let repo = RosterMemoryRepo::new(pool.clone());

    repo.upsert(def_a.id, "W1AW", Some("Maria"), Some("Hartford, CT"), 1_000)
        .await
        .expect("remember on A");

    // A holds the memory; B does not (a different remembered value would leak
    // an operator-entered identity across nets).
    assert_eq!(
        repo.lookup(def_a.id, "W1AW")
            .await
            .expect("lookup A")
            .expect("present")
            .name
            .as_deref(),
        Some("Maria")
    );
    assert_eq!(
        repo.lookup(def_b.id, "W1AW").await.expect("lookup B"),
        None,
        "the same callsign on a DIFFERENT definition is a separate (absent) row"
    );

    // The same callsign on B is an INDEPENDENT row, not a shared one.
    repo.upsert(def_b.id, "W1AW", Some("Bob"), None, 2_000)
        .await
        .expect("remember on B");
    assert_eq!(
        repo.lookup(def_a.id, "W1AW")
            .await
            .expect("lookup A again")
            .expect("present")
            .name
            .as_deref(),
        Some("Maria"),
        "definition A's memory is untouched by a write to definition B"
    );
}

#[tokio::test]
async fn add_check_in_writes_roster_memory_in_the_same_commit() {
    // A committed checkin.added carrying name/location
    // upserts the per-net roster-memory row atomically with the append — the
    // next session (same definition) can then prefill the returning station.
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "mem-add@example.com").await;
    let memory = RosterMemoryRepo::new(pool.clone());
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let callsign = parse_callsign("W1AW").expect("valid");
    let name = parse_name("Maria").expect("valid");
    let location = parse_location("Hartford, CT").expect("valid");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: name.as_ref(),
            location: location.as_ref(),
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add with identity");

    let remembered = memory
        .lookup(definition.id, "W1AW")
        .await
        .expect("lookup")
        .expect("memory written in the same commit");
    assert_eq!(remembered.name.as_deref(), Some("Maria"));
    assert_eq!(remembered.location.as_deref(), Some("Hartford, CT"));
}

#[tokio::test]
async fn a_check_in_on_a_closed_session_writes_no_roster_memory() {
    // A rolled-back add (here: NotLive on a closed session)
    // never writes memory — the upsert lives in the same transaction that the
    // guarded gate refuses, so nothing persists.
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "mem-closed@example.com").await;
    let memory = RosterMemoryRepo::new(pool.clone());
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    sessions
        .close(row.id, started_at + 500, Some(actor))
        .await
        .expect("close");

    let callsign = parse_callsign("W1AW").expect("valid");
    let name = parse_name("Maria").expect("valid");
    let outcome = sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: name.as_ref(),
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add returns an outcome");
    assert!(matches!(outcome, AddCheckInOutcome::NotLive));
    assert_eq!(
        memory.lookup(definition.id, "W1AW").await.expect("lookup"),
        None,
        "a refused check-in leaves no roster memory"
    );
}

#[tokio::test]
async fn a_duplicate_add_does_not_double_write_roster_memory() {
    // The second add with the SAME clientEventId rolls back
    // (idempotency index), so its memory upsert rolls back too — the count is
    // NOT bumped twice and the first add's identity stands.
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "mem-dup@example.com").await;
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let callsign = parse_callsign("W1AW").expect("valid");
    let name = parse_name("Maria").expect("valid");
    let client_event_id = uuid::Uuid::now_v7();
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: Some(client_event_id),
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: name.as_ref(),
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("first add");
    // The duplicate (same clientEventId) is refused with no phantom event.
    let dup = sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: Some(client_event_id),
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: None,
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 2_000,
        })
        .await
        .expect("duplicate add");
    assert!(matches!(dup, AddCheckInOutcome::Duplicate));

    let count: i64 = sqlx::query_scalar(
        "SELECT check_in_count FROM net_definition_roster
         WHERE definition_id = $1 AND callsign = $2",
    )
    .bind(definition.id)
    .bind("W1AW")
    .fetch_one(&pool)
    .await
    .expect("read count");
    assert_eq!(
        count, 1,
        "the rolled-back duplicate does not bump the memory count"
    );
}

#[tokio::test]
async fn a_callsign_only_add_after_a_named_add_keeps_the_remembered_name() {
    // A returning station logged callsign-only (a second
    // add of the same callsign, no name) must not erase the name the first add
    // remembered — COALESCE-keep-last-non-null through the real check-in path.
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "mem-coalesce@example.com").await;
    let memory = RosterMemoryRepo::new(pool.clone());
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let callsign = parse_callsign("W1AW").expect("valid");
    let name = parse_name("Maria").expect("valid");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id: uuid::Uuid::now_v7(),
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: name.as_ref(),
            location: None,
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("named add");
    // Same callsign, callsign-only (no name) — a distinct check-in row.
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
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
            actor_id: Some(actor),
            at_millis: started_at + 2_000,
        })
        .await
        .expect("callsign-only add");

    let remembered = memory
        .lookup(definition.id, "W1AW")
        .await
        .expect("lookup")
        .expect("present");
    assert_eq!(
        remembered.name.as_deref(),
        Some("Maria"),
        "the callsign-only add did not erase the remembered name"
    );
}

#[tokio::test]
async fn edit_check_in_updates_roster_memory_but_a_remove_does_not() {
    // A checkin.updated writes the committed identity to
    // memory (so the next session prefills the corrected name); a checkin.removed
    // is a tombstone and never writes memory.
    let (_database, pool) = migrated_pool().await;
    let (sessions, log, definition) = seed_definition(&pool, "mem-edit@example.com").await;
    let memory = RosterMemoryRepo::new(pool.clone());
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    let callsign = parse_callsign("W1AW").expect("valid");
    // Callsign-only add — no memory identity yet.
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id,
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
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("add");
    assert_eq!(
        memory
            .lookup(definition.id, "W1AW")
            .await
            .expect("lookup")
            .expect("row exists from the add")
            .name,
        None
    );

    // Edit sets the name → memory now remembers it (version 1 at add).
    let name = parse_name("Maria").expect("valid");
    let location = parse_location("Hartford, CT").expect("valid");
    let outcome = sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 1,
            callsign: &callsign,
            name: name.as_ref(),
            location: location.as_ref(),
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 2_000,
        })
        .await
        .expect("edit");
    assert!(matches!(outcome, EditCheckInOutcome::Applied(_)));
    let after_edit = memory
        .lookup(definition.id, "W1AW")
        .await
        .expect("lookup")
        .expect("present");
    assert_eq!(after_edit.name.as_deref(), Some("Maria"));
    assert_eq!(after_edit.location.as_deref(), Some("Hartford, CT"));

    // Remove the entry (version is now 2 after the edit) — memory is NOT touched.
    let removed = sessions
        .remove_check_in(row.id, check_in_id, 2, Some(actor), started_at + 3_000)
        .await
        .expect("remove");
    assert!(matches!(removed, EditCheckInOutcome::Applied(_)));
    let after_remove = memory
        .lookup(definition.id, "W1AW")
        .await
        .expect("lookup")
        .expect("memory survives the tombstone");
    assert_eq!(
        after_remove.name.as_deref(),
        Some("Maria"),
        "a checkin.removed does not rewrite roster memory"
    );
    // Sanity: the roster row itself is gone from the fold.
    let events = log.events_since(row.id, 0).await.expect("log");
    assert!(netroll_domain::fold::replay(&events, 0).roster.is_empty());
}

#[tokio::test]
async fn editing_a_check_in_to_deliberately_clear_the_name_clears_the_remembered_memory() {
    // `checkin.updated` carries the FULL
    // post-edit field set with REPLACE (not merge) semantics on the roster
    // entry itself (fold.rs) — if staff deliberately blank the Name field to
    // correct a mistaken entry, the roster-memory projection must reflect that
    // cleared value too. The COALESCE-keep-last-non-null policy is correct for
    // the ADD path (a later callsign-only add must not erase memory) but must
    // NOT apply to an explicit edit, or a wrong remembered name could never be
    // un-set — a real bug distinct from the ADD-path behavior this same file
    // already covers in `a_callsign_only_add_after_a_named_add_keeps_the_remembered_name`.
    let (_database, pool) = migrated_pool().await;
    let (sessions, _log, definition) = seed_definition(&pool, "mem-clear@example.com").await;
    let memory = RosterMemoryRepo::new(pool.clone());
    let actor = seed_account(&pool, "op-actor@example.com").await;
    let started_at = now_millis();
    let row = match sessions
        .start(&definition, Some(actor), None, started_at)
        .await
        .expect("start")
    {
        StartOutcome::Started(row) => row,
        other => panic!("expected Started, got {other:?}"),
    };
    let check_in_id = uuid::Uuid::now_v7();
    let callsign = parse_callsign("W1AW").expect("valid");
    let name = parse_name("Maria").expect("valid");
    let location = parse_location("Hartford, CT").expect("valid");
    sessions
        .add_check_in(NewCheckIn {
            session_id: row.id,
            callsign: &callsign,
            check_in_id,
            client_event_id: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            name: name.as_ref(),
            location: location.as_ref(),
            grid: None,
            source: CheckInSource::Staff,
            via: None,
            relayed_by: None,
            added_by_callsign: None,
            actor_id: Some(actor),
            at_millis: started_at + 1_000,
        })
        .await
        .expect("named add");
    assert_eq!(
        memory
            .lookup(definition.id, "W1AW")
            .await
            .expect("lookup")
            .expect("row exists from the add")
            .name
            .as_deref(),
        Some("Maria")
    );

    // Edit DELIBERATELY clears the name (and location) — the operator decided
    // "Maria" was wrong and wants no name recorded.
    let outcome = sessions
        .edit_check_in(CheckInEdit {
            session_id: row.id,
            check_in_id,
            expected_version: 1,
            callsign: &callsign,
            name: None,
            location: None,
            grid: None,
            signal_report: None,
            staying: StayingStatus::InAndOut,
            precedence: Precedence::Routine,
            traffic: None,
            notes: None,
            public_note: None,
            via: None,
            relayed_by: None,
            actor_id: Some(actor),
            at_millis: started_at + 2_000,
        })
        .await
        .expect("edit");
    assert!(matches!(outcome, EditCheckInOutcome::Applied(_)));

    let after_clear = memory
        .lookup(definition.id, "W1AW")
        .await
        .expect("lookup")
        .expect("row still exists");
    assert_eq!(
        after_clear.name, None,
        "a deliberate edit-clear must REPLACE the remembered name to None, not \
         COALESCE-preserve the stale value forever"
    );
    assert_eq!(
        after_clear.location, None,
        "a deliberate edit-clear must REPLACE the remembered location to None too"
    );
}
