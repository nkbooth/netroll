// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The public discovery read model.

#[path = "support/pg_fixtures.rs"]
mod pg_fixtures;
#[path = "support/postgres.rs"]
mod support_postgres;

use netroll_adapters::pg::discovery::DiscoveryRepo;
use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
use netroll_adapters::pg::schedules::ScheduleRepo;
use netroll_domain::net::connection::{NetConnectionKind, NetConnectionSet};
use netroll_domain::net::discovery::{
    ConnectionKindFilter, DiscoveryFilters, DiscoveryQuery, DiscoverySort,
};
use netroll_domain::net::enums::{Band, Mode, NetCategory, NetType, Visibility};
use netroll_domain::net::schedule::Schedule;
use netroll_domain::net::validation::NetDefinitionFields;
use pg_fixtures::{
    DAY_MILLIS, echolink_connections, migrated_pool, now_millis, rf_connections,
    sample_connections, sample_fields, seed_account, start_live_session,
};

/// Creates a Listed net from `fields` and materializes ONE future occurrence
/// at `now + start_offset_millis`, returning the definition id.
#[expect(
    clippy::too_many_arguments,
    reason = "a test seeding helper that names every fact a discovery row is built from; the \
              eighth argument is the connection set, a separate input"
)]
async fn seed_upcoming(
    defs: &NetDefinitionRepo,
    schedules: &ScheduleRepo,
    owner: uuid::Uuid,
    token: &str,
    fields: &NetDefinitionFields,
    connections: &NetConnectionSet,
    now: u64,
    start_offset_millis: u64,
) -> uuid::Uuid {
    let def = defs
        .create(fields, connections, owner, token, now)
        .await
        .expect("create definition");
    schedules
        .set_schedule(
            def.id,
            &Schedule::OneOff {
                start_at_millis: now + start_offset_millis,
                timezone: chrono_tz::UTC,
            },
            now,
        )
        .await
        .expect("materialize one-off occurrence");
    def.id
}

/// `sample_fields()` with `mutate` applied — a terse per-test field builder.
fn fields_with(mutate: impl FnOnce(&mut NetDefinitionFields)) -> NetDefinitionFields {
    let mut fields = sample_fields();
    mutate(&mut fields);
    fields
}

#[tokio::test]
async fn list_discovery_upcoming_joins_definition_fields_and_orders_by_time_ascending() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let discovery = DiscoveryRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    // Created later-first to prove ordering is by time, not insertion order.
    let later = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-disc-later",
        &fields_with(|f| f.title = "Later Net".to_owned()),
        &sample_connections(),
        now,
        5 * DAY_MILLIS,
    )
    .await;
    let sooner = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-disc-sooner",
        &fields_with(|f| f.title = "Sooner Net".to_owned()),
        &sample_connections(),
        now,
        2 * DAY_MILLIS,
    )
    .await;

    let rows = discovery
        .list_discovery_upcoming(&DiscoveryQuery::default(), now, 100)
        .await
        .expect("list discovery upcoming")
        .rows;

    let def_ids: Vec<_> = rows.iter().map(|r| r.definition_id).collect();
    assert_eq!(
        def_ids,
        vec![sooner, later],
        "default sort is soonest scheduled_start_at first"
    );

    // The join carries the definition's display fields onto the row, and the
    // batched connection load carries its ways in; the flat band, mode and
    // frequency the row used to carry are retired.
    let sooner_row = &rows[0];
    assert_eq!(sooner_row.title, "Sooner Net");
    assert_eq!(sooner_row.net_category, NetCategory::Traffic);
    assert_eq!(
        sooner_row
            .connections
            .as_ref()
            .expect("the upcoming read attaches the definition's connections")
            .connections()[0]
            .kind,
        NetConnectionKind::Hf {
            planned_frequency_hz: 14_230_000,
            band: Band::TwentyMeters,
            mode: Mode::Ssb,
        }
    );
    assert_eq!(sooner_row.scheduled_start_at_millis, now + 2 * DAY_MILLIS);
    assert!(sooner_row.definition_version >= 1);
    // The token rides the same joined row, so the card can link to
    // `/nets/t/{token}` without a second read. Asserted here as well as at the
    // HTTP layer because a hardcoded stub would keep that layer green alone
    // (review found exactly that gap on the field it added).
    assert_eq!(sooner_row.link_token, "tok-disc-sooner");
}

#[tokio::test]
async fn list_active_now_carries_the_definitions_link_token_on_the_live_read() {
    // The upcoming read has an adapter-level token assertion explaining why
    // the HTTP layer alone is not enough — and the LIVE read, which this file's own
    // module doc and `api_discovery.rs` both call a SECOND, INDEPENDENT SQL
    // statement, got none. This is that fence: the token must come off
    // `net_definitions` on this statement too, not off the session snapshot,
    // because a token is a property of the definition with no frozen-at-start
    // meaning.
    let (_database, pool) = migrated_pool().await;
    let actor = seed_account(&pool, "active-now-actor@example.com").await;
    let (_sessions, _log, _session) =
        start_live_session(&pool, "active-now@example.com", actor).await;

    let bounded = DiscoveryRepo::new(pool.clone())
        .list_active_now(&DiscoveryQuery::default(), 100)
        .await
        .expect("list active now");

    assert_eq!(
        bounded.rows.len(),
        1,
        "the live Listed net is the only card"
    );
    assert_eq!(
        bounded.rows[0].link_token, "tok-active-now@example.com",
        "the live read projects d.link_token, the token start_live_session issued"
    );
}

#[tokio::test]
async fn list_discovery_upcoming_excludes_unlisted_and_archived() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let discovery = DiscoveryRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    let listed = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-disc-listed",
        &sample_fields(),
        &sample_connections(),
        now,
        DAY_MILLIS,
    )
    .await;
    let unlisted = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-disc-unlisted",
        &fields_with(|f| f.visibility = Visibility::Unlisted),
        &sample_connections(),
        now,
        DAY_MILLIS,
    )
    .await;
    let archived = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-disc-archived",
        &sample_fields(),
        &sample_connections(),
        now,
        DAY_MILLIS,
    )
    .await;
    defs.archive(archived, now).await.expect("archive");

    let rows = discovery
        .list_discovery_upcoming(&DiscoveryQuery::default(), now, 100)
        .await
        .expect("list discovery upcoming")
        .rows;
    let def_ids: std::collections::HashSet<_> = rows.iter().map(|r| r.definition_id).collect();

    assert!(def_ids.contains(&listed), "the Listed net appears");
    assert!(
        !def_ids.contains(&unlisted),
        "an Unlisted net never appears in discovery"
    );
    assert!(
        !def_ids.contains(&archived),
        "an archived net never appears in discovery"
    );
}

#[tokio::test]
async fn list_discovery_upcoming_past_occurrences_are_excluded() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let discovery = DiscoveryRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    let def = defs
        .create(
            &sample_fields(),
            &sample_connections(),
            owner,
            "tok-disc-past",
            now,
        )
        .await
        .expect("create");
    // A past occurrence (provenance) seeded directly — it must not surface.
    let past = now - 3 * DAY_MILLIS;
    sqlx::query(
        "INSERT INTO net_occurrences (id, definition_id, scheduled_start_at) VALUES ($1,$2,$3)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(def.id)
    .bind(chrono::DateTime::from_timestamp_millis(past as i64).unwrap())
    .execute(&pool)
    .await
    .expect("seed past occurrence");

    let rows = discovery
        .list_discovery_upcoming(&DiscoveryQuery::default(), now, 100)
        .await
        .expect("list")
        .rows;
    assert!(
        rows.is_empty(),
        "only occurrences with scheduled_start_at > now surface"
    );
}

#[tokio::test]
async fn list_discovery_upcoming_filters_narrow_the_set() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let discovery = DiscoveryRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    // A 20m/ssb/traffic/open net in CT titled "Sunday Traffic".
    let a = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-f-a",
        &fields_with(|f| {
            f.title = "Sunday Traffic".to_owned();
            f.net_category = NetCategory::Traffic;
            f.net_type = NetType::Open;
            f.state = Some("CT".to_owned());
        }),
        &rf_connections(Band::TwentyMeters, Mode::Ssb),
        now,
        DAY_MILLIS,
    )
    .await;
    // A 2m/fm/emergency/roll-call net in MA titled "Monday Emergency".
    let b = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-f-b",
        &fields_with(|f| {
            f.title = "Monday Emergency".to_owned();
            f.net_category = NetCategory::Emergency;
            f.net_type = NetType::RollCall;
            f.state = Some("MA".to_owned());
        }),
        &rf_connections(Band::TwoMeters, Mode::Fm),
        now,
        2 * DAY_MILLIS,
    )
    .await;
    // An EchoLink-only club roll-call in VT titled "Tuesday EchoLink" — no band,
    // no mode, so no filter above can reach it.
    let c = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-f-c",
        &fields_with(|f| {
            f.title = "Tuesday EchoLink".to_owned();
            f.net_category = NetCategory::Club;
            f.net_type = NetType::RollCall;
            f.state = Some("VT".to_owned());
        }),
        &echolink_connections(),
        now,
        3 * DAY_MILLIS,
    )
    .await;

    let only = |rows: &[netroll_domain::ports::nets::DiscoveryUpcomingRow], id: uuid::Uuid| {
        let ids: Vec<_> = rows.iter().map(|r| r.definition_id).collect();
        assert_eq!(ids, vec![id], "filter must return exactly the matching net");
    };
    let ids_of = |rows: &[netroll_domain::ports::nets::DiscoveryUpcomingRow]| {
        rows.iter().map(|r| r.definition_id).collect::<Vec<_>>()
    };
    let kind_query = |kind: &str| DiscoveryQuery {
        filters: DiscoveryFilters {
            kind: Some(ConnectionKindFilter::try_from(kind).expect("a filterable kind")),
            ..Default::default()
        },
        sort: DiscoverySort::Time,
        sort_unavailable: None,
    };

    // Empty filter returns all three.
    let all = discovery
        .list_discovery_upcoming(&DiscoveryQuery::default(), now, 100)
        .await
        .expect("all")
        .rows;
    assert_eq!(all.len(), 3, "an empty filter returns all upcoming");

    // Connection kind, in BOTH directions: the EchoLink-only
    // net is the ONLY answer to `echolink`, is ABSENT from `hf`, and `repeater`
    // — a kind no seeded net has — narrows to nothing. A predicate that is
    // accidentally a no-op passes the first half alone.
    only(
        &discovery
            .list_discovery_upcoming(&kind_query("echolink"), now, 100)
            .await
            .expect("kind filter")
            .rows,
        c,
    );
    assert_eq!(
        ids_of(
            &discovery
                .list_discovery_upcoming(&kind_query("hf"), now, 100)
                .await
                .expect("hf kind filter")
                .rows
        ),
        vec![a, b],
        "both RF nets are HF ways; the EchoLink net is not"
    );
    assert!(
        discovery
            .list_discovery_upcoming(&kind_query("repeater"), now, 100)
            .await
            .expect("repeater kind filter")
            .rows
            .is_empty(),
        "no seeded net has a repeater way"
    );

    // Band.
    only(
        &discovery
            .list_discovery_upcoming(
                &DiscoveryQuery {
                    filters: DiscoveryFilters {
                        band: Some(Band::TwoMeters),
                        ..Default::default()
                    },
                    sort: DiscoverySort::Time,
                    sort_unavailable: None,
                },
                now,
                100,
            )
            .await
            .expect("band filter")
            .rows,
        b,
    );

    // Mode.
    only(
        &discovery
            .list_discovery_upcoming(
                &DiscoveryQuery {
                    filters: DiscoveryFilters {
                        mode: Some(Mode::Ssb),
                        ..Default::default()
                    },
                    sort: DiscoverySort::Time,
                    sort_unavailable: None,
                },
                now,
                100,
            )
            .await
            .expect("mode filter")
            .rows,
        a,
    );

    // Category.
    only(
        &discovery
            .list_discovery_upcoming(
                &DiscoveryQuery {
                    filters: DiscoveryFilters {
                        net_category: Some(NetCategory::Emergency),
                        ..Default::default()
                    },
                    sort: DiscoverySort::Time,
                    sort_unavailable: None,
                },
                now,
                100,
            )
            .await
            .expect("category filter")
            .rows,
        b,
    );

    // Net type.
    only(
        &discovery
            .list_discovery_upcoming(
                &DiscoveryQuery {
                    filters: DiscoveryFilters {
                        net_type: Some(NetType::Open),
                        ..Default::default()
                    },
                    sort: DiscoverySort::Time,
                    sort_unavailable: None,
                },
                now,
                100,
            )
            .await
            .expect("type filter")
            .rows,
        a,
    );

    // Geography (state).
    only(
        &discovery
            .list_discovery_upcoming(
                &DiscoveryQuery {
                    filters: DiscoveryFilters {
                        state: Some("MA".to_owned()),
                        ..Default::default()
                    },
                    sort: DiscoverySort::Time,
                    sort_unavailable: None,
                },
                now,
                100,
            )
            .await
            .expect("state filter")
            .rows,
        b,
    );

    // Case-insensitive substring on title.
    only(
        &discovery
            .list_discovery_upcoming(
                &DiscoveryQuery {
                    filters: DiscoveryFilters {
                        name: Some("sunday".to_owned()),
                        ..Default::default()
                    },
                    sort: DiscoverySort::Time,
                    sort_unavailable: None,
                },
                now,
                100,
            )
            .await
            .expect("name filter")
            .rows,
        a,
    );

    // Combined filters AND together: band=2m AND mode=fm matches only B.
    only(
        &discovery
            .list_discovery_upcoming(
                &DiscoveryQuery {
                    filters: DiscoveryFilters {
                        band: Some(Band::TwoMeters),
                        mode: Some(Mode::Fm),
                        ..Default::default()
                    },
                    sort: DiscoverySort::Time,
                    sort_unavailable: None,
                },
                now,
                100,
            )
            .await
            .expect("combined filter")
            .rows,
        b,
    );

    // Contradictory combined filters (band=2m AND mode=ssb) match nothing.
    let none = discovery
        .list_discovery_upcoming(
            &DiscoveryQuery {
                filters: DiscoveryFilters {
                    band: Some(Band::TwoMeters),
                    mode: Some(Mode::Ssb),
                    ..Default::default()
                },
                sort: DiscoverySort::Time,
                sort_unavailable: None,
            },
            now,
            100,
        )
        .await
        .expect("contradictory filter")
        .rows;
    assert!(
        none.is_empty(),
        "AND of contradictory filters returns nothing"
    );
}

#[tokio::test]
async fn list_discovery_upcoming_sort_by_name_reorders_deterministically() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let discovery = DiscoveryRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    // "Zulu" is sooner in time; "Alpha" is later. Time sort => Zulu first;
    // name sort => Alpha first — the reorder proves the sort key is honored.
    let zulu = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-s-zulu",
        &fields_with(|f| f.title = "Zulu Net".to_owned()),
        &sample_connections(),
        now,
        DAY_MILLIS,
    )
    .await;
    let alpha = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-s-alpha",
        &fields_with(|f| f.title = "Alpha Net".to_owned()),
        &sample_connections(),
        now,
        2 * DAY_MILLIS,
    )
    .await;

    let by_time: Vec<_> = discovery
        .list_discovery_upcoming(&DiscoveryQuery::default(), now, 100)
        .await
        .expect("time sort")
        .rows
        .iter()
        .map(|r| r.definition_id)
        .collect();
    assert_eq!(by_time, vec![zulu, alpha], "time sort: soonest first");

    let by_name: Vec<_> = discovery
        .list_discovery_upcoming(
            &DiscoveryQuery {
                filters: DiscoveryFilters::default(),
                sort: DiscoverySort::Name,
                sort_unavailable: None,
            },
            now,
            100,
        )
        .await
        .expect("name sort")
        .rows
        .iter()
        .map(|r| r.definition_id)
        .collect();
    assert_eq!(
        by_name,
        vec![alpha, zulu],
        "name sort: 'Alpha' before 'Zulu' regardless of time"
    );
}

#[tokio::test]
async fn list_discovery_upcoming_respects_the_limit_cap() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let discovery = DiscoveryRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    for i in 0..3u64 {
        seed_upcoming(
            &defs,
            &schedules,
            owner,
            &format!("tok-lim-{i}"),
            &sample_fields(),
            &sample_connections(),
            now,
            (i + 1) * DAY_MILLIS,
        )
        .await;
    }

    let capped = discovery
        .list_discovery_upcoming(&DiscoveryQuery::default(), now, 2)
        .await
        .expect("capped list");
    assert_eq!(capped.rows.len(), 2, "the result set honors the limit cap");
    // The cap and the STATEMENT that it bit are two facts, and only the first
    // was asserted here. Without this line
    // `truncated` can be hardcoded `false` and every test in this file stays
    // green — the flag is fenced only at the HTTP layer, where each fixture
    // costs 200+ seeded rows to reach a one-line adapter predicate.
    assert!(
        capped.truncated,
        "three matching rows served at a bound of two is a CUT, and the row \
         set alone cannot say so"
    );

    // The other side of the boundary, and the reason the split is `>` and not
    // `==`: exactly the bound is a COMPLETE answer.
    let exact = discovery
        .list_discovery_upcoming(&DiscoveryQuery::default(), now, 3)
        .await
        .expect("exact list");
    assert_eq!(exact.rows.len(), 3);
    assert!(
        !exact.truncated,
        "three matching rows served at a bound of three is complete"
    );
}

/// `country`/`state`/`grid` are free-text
/// (not enum) filters, so an exact case-sensitive `=` silently returns an
/// empty set for any case mismatch — a false negative a visitor reading the
/// wire copy verbatim (e.g. "CT" from a definition body) would never trigger,
/// but a visitor typing casually ("ct") would. Asserts country/state/grid
/// narrow the set (country/grid had no direct coverage before this) AND that
/// the match is case-insensitive, mirroring the `name` filter's posture.
#[tokio::test]
async fn list_discovery_upcoming_geography_filters_are_case_insensitive_and_narrow_the_set() {
    let (_database, pool) = migrated_pool().await;
    let defs = NetDefinitionRepo::new(pool.clone());
    let schedules = ScheduleRepo::new(pool.clone());
    let discovery = DiscoveryRepo::new(pool.clone());
    let owner = seed_account(&pool, "owner@example.com").await;
    let now = now_millis();

    let ct_net = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-geo-ct",
        &fields_with(|f| {
            f.title = "Connecticut Net".to_owned();
            f.country = Some("USA".to_owned());
            f.state = Some("CT".to_owned());
            f.grid = Some(netroll_domain::profile::parse_grid("FN31").expect("valid grid"));
        }),
        &sample_connections(),
        now,
        DAY_MILLIS,
    )
    .await;
    let ma_net = seed_upcoming(
        &defs,
        &schedules,
        owner,
        "tok-geo-ma",
        &fields_with(|f| {
            f.title = "Massachusetts Net".to_owned();
            f.country = Some("USA".to_owned());
            f.state = Some("MA".to_owned());
            f.grid = Some(netroll_domain::profile::parse_grid("FN42").expect("valid grid"));
        }),
        &sample_connections(),
        now,
        2 * DAY_MILLIS,
    )
    .await;

    let by = |filters: DiscoveryFilters| DiscoveryQuery {
        filters,
        sort: DiscoverySort::Time,
        sort_unavailable: None,
    };
    let only = |rows: &[netroll_domain::ports::nets::DiscoveryUpcomingRow], id: uuid::Uuid| {
        let ids: Vec<_> = rows.iter().map(|r| r.definition_id).collect();
        assert_eq!(ids, vec![id], "geography filter must match exactly one net");
    };

    // Country narrows nothing here (both USA) but must not exclude either —
    // proves `country` is wired, not silently ignored.
    let both = discovery
        .list_discovery_upcoming(
            &by(DiscoveryFilters {
                country: Some("USA".to_owned()),
                ..Default::default()
            }),
            now,
            100,
        )
        .await
        .expect("country filter")
        .rows;
    assert_eq!(both.len(), 2, "country=USA matches both nets");

    // State, exact case, narrows to one (direct coverage — was untested).
    only(
        &discovery
            .list_discovery_upcoming(
                &by(DiscoveryFilters {
                    state: Some("MA".to_owned()),
                    ..Default::default()
                }),
                now,
                100,
            )
            .await
            .expect("state filter")
            .rows,
        ma_net,
    );

    // State, mismatched case ("ct" vs stored "CT") still narrows to one.
    only(
        &discovery
            .list_discovery_upcoming(
                &by(DiscoveryFilters {
                    state: Some("ct".to_owned()),
                    ..Default::default()
                }),
                now,
                100,
            )
            .await
            .expect("case-insensitive state filter")
            .rows,
        ct_net,
    );

    // Grid, direct coverage (was untested), mismatched case ("fn42" vs the
    // canonically-stored "FN42") still narrows to one.
    only(
        &discovery
            .list_discovery_upcoming(
                &by(DiscoveryFilters {
                    grid: Some("fn42".to_owned()),
                    ..Default::default()
                }),
                now,
                100,
            )
            .await
            .expect("case-insensitive grid filter")
            .rows,
        ma_net,
    );
}
