// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Schedules and the planned occurrences they materialize.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::schedules::ScheduleRepo;
use netroll_domain::net::enums::Visibility;
use netroll_domain::net::schedule::{Frequency, RecurringSchedule, Schedule};
use netroll_domain::ports::nets::MATERIALIZATION_HORIZON_MILLIS;
use pg_fixtures::{
    DAY_MILLIS, migrated_pool, now_millis, sample_connections, sample_fields, seed_account,
};
use sqlx::PgPool;

fn weekly_utc(hour: u8) -> Schedule {
    Schedule::Recurring(RecurringSchedule {
        frequency: Frequency::Weekly,
        timezone: chrono_tz::UTC,
        hour,
        minute: 0,
        weekday: Some(chrono::Weekday::Mon),
        day_of_month: None,
    })
}

async fn occurrence_count(pool: &PgPool, definition_id: uuid::Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM net_occurrences WHERE definition_id = $1")
        .bind(definition_id)
        .fetch_one(pool)
        .await
        .expect("count occurrences")
}

#[tokio::test]
async fn set_schedule_one_off_materializes_exactly_one_occurrence() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();
    let def = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-oneoff",
            now,
        )
        .await
        .expect("create");

    let start = now + 5 * DAY_MILLIS;
    let one_off = Schedule::OneOff {
        start_at_millis: start,
        timezone: chrono_tz::UTC,
    };
    schedules
        .set_schedule(def.id, &one_off, now)
        .await
        .expect("set one-off");

    let occ = schedules
        .upcoming_for_definition(def.id, now)
        .await
        .expect("list");
    assert_eq!(occ.len(), 1, "a one-off writes exactly one occurrence");
    assert_eq!(occ[0].scheduled_start_at_millis, start);
}

#[tokio::test]
async fn set_schedule_recurring_is_idempotent_on_repeat() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();
    let def = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-weekly",
            now,
        )
        .await
        .expect("create");

    schedules
        .set_schedule(def.id, &weekly_utc(20), now)
        .await
        .expect("set weekly");
    let first = occurrence_count(&pool, def.id).await;
    assert!(first > 0, "a weekly rule materializes horizon occurrences");

    // Re-calling with the SAME rule adds no duplicates (idempotency).
    schedules
        .set_schedule(def.id, &weekly_utc(20), now)
        .await
        .expect("re-set same weekly");
    assert_eq!(
        occurrence_count(&pool, def.id).await,
        first,
        "re-setting the same rule creates no duplicate occurrences"
    );
}

#[tokio::test]
async fn replace_schedule_regenerates_future_and_leaves_past_untouched() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();
    let def = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-replace",
            now,
        )
        .await
        .expect("create");

    // Seed a PAST occurrence directly (provenance) that no rule would produce.
    let past = now - 10 * DAY_MILLIS;
    sqlx::query(
        "INSERT INTO net_occurrences (id, definition_id, scheduled_start_at) VALUES ($1,$2,$3)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(def.id)
    .bind(chrono::DateTime::from_timestamp_millis(past as i64).unwrap())
    .execute(&pool)
    .await
    .expect("seed past occurrence");

    schedules
        .set_schedule(def.id, &weekly_utc(20), now)
        .await
        .expect("set weekly 20:00");
    let hour20: Vec<u64> = schedules
        .upcoming_for_definition(def.id, now)
        .await
        .expect("list")
        .iter()
        .map(|o| o.scheduled_start_at_millis)
        .collect();

    // Replace with a different time-of-day: future occurrences at 20:00 must
    // be gone, replaced by the new rule's; the PAST occurrence survives.
    schedules
        .set_schedule(def.id, &weekly_utc(2), now)
        .await
        .expect("replace with weekly 02:00");
    let after = schedules
        .upcoming_for_definition(def.id, now)
        .await
        .expect("list");
    for o in &after {
        assert!(
            !hour20.contains(&o.scheduled_start_at_millis),
            "no stale 20:00 future occurrence remains after the rule changed"
        );
    }
    // The past occurrence is untouched (still present).
    let past_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM net_occurrences WHERE definition_id = $1 AND scheduled_start_at <= $2",
    )
    .bind(def.id)
    .bind(chrono::DateTime::from_timestamp_millis(now as i64).unwrap())
    .fetch_one(&pool)
    .await
    .expect("count past");
    assert_eq!(
        past_rows, 1,
        "the past occurrence is provenance — never rewritten"
    );
}

#[tokio::test]
async fn replace_schedule_across_a_genuine_recurrence_shape_change_has_no_dup_or_drop() {
    // The hardest case: not a no-op re-save or a same-shape time tweak
    // (covered above), but the recurrence RULE ITSELF changing shape —
    // weekly Monday -> weekly Wednesday, then weekly -> monthly. Every
    // future occurrence from the OLD shape must be gone, every occurrence
    // from the NEW shape must be present exactly once (no duplicates), and
    // the past occurrence must survive untouched throughout.
    use chrono::Datelike;

    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();
    let def = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-shape-change",
            now,
        )
        .await
        .expect("create");

    let past = now - 10 * DAY_MILLIS;
    sqlx::query(
        "INSERT INTO net_occurrences (id, definition_id, scheduled_start_at) VALUES ($1,$2,$3)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(def.id)
    .bind(chrono::DateTime::from_timestamp_millis(past as i64).unwrap())
    .execute(&pool)
    .await
    .expect("seed past occurrence");

    let weekly_on = |weekday: chrono::Weekday| {
        Schedule::Recurring(RecurringSchedule {
            frequency: Frequency::Weekly,
            timezone: chrono_tz::UTC,
            hour: 20,
            minute: 0,
            weekday: Some(weekday),
            day_of_month: None,
        })
    };
    let monthly_on = |day_of_month: u8| {
        Schedule::Recurring(RecurringSchedule {
            frequency: Frequency::Monthly,
            timezone: chrono_tz::UTC,
            hour: 20,
            minute: 0,
            weekday: None,
            day_of_month: Some(day_of_month),
        })
    };

    // Step 1: weekly Monday.
    schedules
        .set_schedule(def.id, &weekly_on(chrono::Weekday::Mon), now)
        .await
        .expect("set weekly Monday");
    let monday_occurrences: Vec<u64> = schedules
        .upcoming_for_definition(def.id, now)
        .await
        .expect("list")
        .iter()
        .map(|o| o.scheduled_start_at_millis)
        .collect();
    assert!(!monday_occurrences.is_empty());
    for millis in &monday_occurrences {
        let weekday = chrono::DateTime::from_timestamp_millis(*millis as i64)
            .unwrap()
            .weekday();
        assert_eq!(
            weekday,
            chrono::Weekday::Mon,
            "every occurrence is a Monday"
        );
    }

    // Step 2: change the weekday (weekly Monday -> weekly Wednesday). The
    // rule's SHAPE is the same (still weekly) but the day filter differs —
    // every stored instant must move.
    schedules
        .set_schedule(def.id, &weekly_on(chrono::Weekday::Wed), now)
        .await
        .expect("replace with weekly Wednesday");
    let wednesday_occurrences: Vec<u64> = schedules
        .upcoming_for_definition(def.id, now)
        .await
        .expect("list")
        .iter()
        .map(|o| o.scheduled_start_at_millis)
        .collect();
    assert!(!wednesday_occurrences.is_empty());
    for millis in &wednesday_occurrences {
        assert!(
            !monday_occurrences.contains(millis),
            "no stale Monday occurrence survives the weekday change"
        );
        let weekday = chrono::DateTime::from_timestamp_millis(*millis as i64)
            .unwrap()
            .weekday();
        assert_eq!(
            weekday,
            chrono::Weekday::Wed,
            "every surviving occurrence is a Wednesday"
        );
    }
    // No duplicates: the independently-generated instant set for the new
    // rule matches exactly what set_schedule materialized (same length as a
    // dedup would report, since occurrences_between already dedups).
    let expected_wed = netroll_domain::net::schedule::occurrences_between(
        &weekly_on(chrono::Weekday::Wed),
        now,
        now + MATERIALIZATION_HORIZON_MILLIS,
    );
    assert_eq!(
        {
            let mut got = wednesday_occurrences.clone();
            got.sort_unstable();
            got
        },
        expected_wed,
        "the materialized set matches the new rule's instants exactly, once each"
    );

    // Step 3: change frequency entirely (weekly -> monthly). This flips the
    // stored columns' shape (weekday -> NULL, day_of_month populated) via the
    // ON CONFLICT DO UPDATE — every Wednesday occurrence must vanish and only
    // day-15-of-the-month occurrences remain.
    schedules
        .set_schedule(def.id, &monthly_on(15), now)
        .await
        .expect("replace with monthly day 15");
    let monthly_occurrences: Vec<u64> = schedules
        .upcoming_for_definition(def.id, now)
        .await
        .expect("list")
        .iter()
        .map(|o| o.scheduled_start_at_millis)
        .collect();
    assert!(!monthly_occurrences.is_empty());
    for millis in &monthly_occurrences {
        assert!(
            !wednesday_occurrences.contains(millis),
            "no stale weekly occurrence survives the frequency change"
        );
        let day = chrono::DateTime::from_timestamp_millis(*millis as i64)
            .unwrap()
            .day();
        assert_eq!(day, 15, "every surviving occurrence is the 15th");
    }
    let expected_monthly = netroll_domain::net::schedule::occurrences_between(
        &monthly_on(15),
        now,
        now + MATERIALIZATION_HORIZON_MILLIS,
    );
    assert_eq!(
        {
            let mut got = monthly_occurrences.clone();
            got.sort_unstable();
            got
        },
        expected_monthly,
        "no duplicates after the frequency change: exactly one row per new-rule instant"
    );

    // The past occurrence survived every replacement, untouched.
    let past_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM net_occurrences WHERE definition_id = $1 AND scheduled_start_at <= $2",
    )
    .bind(def.id)
    .bind(chrono::DateTime::from_timestamp_millis(now as i64).unwrap())
    .fetch_one(&pool)
    .await
    .expect("count past");
    assert_eq!(
        past_rows, 1,
        "the past occurrence is provenance — survives every rule-shape change"
    );
}

#[tokio::test]
async fn clear_schedule_removes_row_and_future_occurrences_only() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();
    let def = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-clear",
            now,
        )
        .await
        .expect("create");

    // A past occurrence (provenance) and a future rule.
    let past = now - 10 * DAY_MILLIS;
    sqlx::query(
        "INSERT INTO net_occurrences (id, definition_id, scheduled_start_at) VALUES ($1,$2,$3)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(def.id)
    .bind(chrono::DateTime::from_timestamp_millis(past as i64).unwrap())
    .execute(&pool)
    .await
    .expect("seed past");
    schedules
        .set_schedule(def.id, &weekly_utc(20), now)
        .await
        .expect("set weekly");

    schedules.clear_schedule(def.id, now).await.expect("clear");

    let schedule_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM net_schedules WHERE definition_id = $1")
            .bind(def.id)
            .fetch_one(&pool)
            .await
            .expect("count schedule");
    assert_eq!(schedule_rows, 0, "the schedule row is removed");

    assert_eq!(
        schedules
            .upcoming_for_definition(def.id, now)
            .await
            .expect("list")
            .len(),
        0,
        "future occurrences are cleared"
    );
    assert_eq!(
        occurrence_count(&pool, def.id).await,
        1,
        "the past occurrence survives"
    );
}

#[tokio::test]
async fn spawn_due_occurrences_is_idempotent_and_advances_the_horizon() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();
    let def = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-spawn",
            now,
        )
        .await
        .expect("create");

    // set_schedule materializes (now, now + HORIZON] at set-time.
    let horizon = MATERIALIZATION_HORIZON_MILLIS;
    schedules
        .set_schedule(def.id, &weekly_utc(20), now)
        .await
        .expect("set weekly");
    let initial = occurrence_count(&pool, def.id).await;

    // Spawning over the SAME window inserts nothing (idempotent).
    let inserted = schedules
        .spawn_due_occurrences(now, horizon)
        .await
        .expect("spawn");
    assert_eq!(
        inserted, 0,
        "spawning the already-materialized window inserts nothing"
    );

    // Advancing `now` beyond the initial window's far edge extends the horizon
    // — occurrences in (now+HORIZON, later+HORIZON] are newly materialized
    // (injected clock — no sleeps).
    let later = now + horizon + 20 * DAY_MILLIS; // past the initial window's far edge
    let inserted_later = schedules
        .spawn_due_occurrences(later, horizon)
        .await
        .expect("spawn later");
    assert!(
        inserted_later > 0,
        "advancing the clock materializes new occurrences"
    );
    assert!(occurrence_count(&pool, def.id).await > initial);

    // Repeating at the same later `now` is idempotent again.
    assert_eq!(
        schedules
            .spawn_due_occurrences(later, horizon)
            .await
            .expect("spawn later repeat"),
        0,
        "the repeat spawn inserts nothing"
    );
}

#[tokio::test]
async fn spawn_due_occurrences_skips_archived_and_one_off() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();
    let horizon = 60 * DAY_MILLIS;

    // An archived net with a recurring schedule: spawn must skip it.
    let archived = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-arch-recurring",
            now,
        )
        .await
        .expect("create archived");
    schedules
        .set_schedule(archived.id, &weekly_utc(20), now)
        .await
        .expect("schedule archived net");
    // Remove its future occurrences so spawn would re-create them IF it didn't skip.
    schedules
        .clear_schedule(archived.id, now)
        .await
        .expect("clear");
    schedules
        .set_schedule(archived.id, &weekly_utc(20), now)
        .await
        .expect("re-set");
    sqlx::query("DELETE FROM net_occurrences WHERE definition_id = $1")
        .bind(archived.id)
        .execute(&pool)
        .await
        .expect("wipe occurrences");
    repo.archive(archived.id, now).await.expect("archive");

    // A one-off net: spawn must skip it (fully materialized at set-time).
    let oneoff = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-oneoff-skip",
            now,
        )
        .await
        .expect("create one-off");
    schedules
        .set_schedule(
            oneoff.id,
            &Schedule::OneOff {
                start_at_millis: now + 5 * DAY_MILLIS,
                timezone: chrono_tz::UTC,
            },
            now,
        )
        .await
        .expect("set one-off");

    let inserted = schedules
        .spawn_due_occurrences(now, horizon)
        .await
        .expect("spawn");
    assert_eq!(
        occurrence_count(&pool, archived.id).await,
        0,
        "an archived net's occurrences are never spawned"
    );
    // The one-off already had its single occurrence; spawn added none for it.
    assert_eq!(
        occurrence_count(&pool, oneoff.id).await,
        1,
        "a one-off is not re-materialized by the spawn"
    );
    assert_eq!(
        inserted, 0,
        "no non-archived recurring net exists in this fixture to spawn for"
    );
}

#[tokio::test]
async fn list_upcoming_occurrences_excludes_unlisted_and_archived() {
    let (_database, pool) = migrated_pool().await;
    let repo = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    let listed = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-up-listed",
            now,
        )
        .await
        .expect("create listed");
    let mut unlisted_fields = sample_fields();
    unlisted_fields.visibility = Visibility::Unlisted;
    let unlisted = repo
        .create(
            &unlisted_fields,
            &sample_connections(),
            owner,
            "tok-up-unlisted",
            now,
        )
        .await
        .expect("create unlisted");
    let archived = repo
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-up-archived",
            now,
        )
        .await
        .expect("create to-archive");

    for d in [listed.id, unlisted.id, archived.id] {
        schedules
            .set_schedule(d, &weekly_utc(20), now)
            .await
            .expect("schedule");
    }
    repo.archive(archived.id, now).await.expect("archive");

    let upcoming = schedules
        .list_upcoming_occurrences(now, 500)
        .await
        .expect("list upcoming");
    let def_ids: std::collections::HashSet<_> = upcoming.iter().map(|o| o.definition_id).collect();
    assert!(
        def_ids.contains(&listed.id),
        "listed net's occurrences appear"
    );
    assert!(
        !def_ids.contains(&unlisted.id),
        "an unlisted net's occurrences never appear in discovery"
    );
    assert!(
        !def_ids.contains(&archived.id),
        "an archived net's occurrences never appear in discovery"
    );
    // Ascending by scheduled_start_at.
    for w in upcoming.windows(2) {
        assert!(w[0].scheduled_start_at_millis <= w[1].scheduled_start_at_millis);
    }
}
