// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The test-database helper's own contract: every caller gets an isolated
//! database, migrated ones come from one template per migration set, handles
//! clean up after themselves, and nothing runs without the per-run server.

#[path = "support/postgres.rs"]
mod support_postgres;

use std::collections::HashSet;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool, SqlSafeStr};
use support_postgres::{
    DATABASE_URL_VAR, TestDatabase, empty_database, migrated_database, migrated_database_from,
    server_connection, server_options, server_options_from, template_name,
};
use tokio::sync::Barrier;
use url::Url;
use uuid::Uuid;

/// A one-migration set whose content is unique to this call, so its template
/// cannot already exist on the server.
fn fresh_migrator(table: &str) -> Migrator {
    migrator_with_sql(probe_sql(table, &Uuid::now_v7().to_string()))
}

/// A migration creating `table`, made unique to `marker` by a comment.
fn probe_sql(table: &str, marker: &str) -> String {
    format!("CREATE TABLE {table} (n int); -- {marker}")
}

fn migrator_with_sql(sql: String) -> Migrator {
    Migrator::with_migrations(vec![Migration::new(
        1,
        "probe".into(),
        MigrationType::Simple,
        AssertSqlSafe(sql).into_sql_str(),
        false,
    )])
}

/// The versions a database records as applied; none when it was never migrated.
async fn applied_versions(pool: &PgPool) -> Vec<i64> {
    let migrated: bool =
        sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NOT NULL")
            .fetch_one(pool)
            .await
            .expect("look for the migrations table");
    if !migrated {
        return Vec::new();
    }
    sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success ORDER BY version")
        .fetch_all(pool)
        .await
        .expect("read the applied migrations")
}

async fn has_table(pool: &PgPool, table: &str) -> bool {
    sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(table)
        .fetch_one(pool)
        .await
        .expect("look for a table")
}

async fn database_exists(name: &str) -> bool {
    let mut server = server_connection().await;
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
        .bind(name)
        .fetch_one(&mut server)
        .await
        .expect("read pg_database")
}

/// The template's catalogue identity, when it exists and is marked a template.
async fn template_oid(name: &str) -> Option<i64> {
    let mut server = server_connection().await;
    sqlx::query_scalar("SELECT oid::int8 FROM pg_database WHERE datname = $1 AND datistemplate")
        .bind(name)
        .fetch_optional(&mut server)
        .await
        .expect("read pg_database")
}

async fn is_template(name: &str) -> bool {
    template_oid(name).await.is_some()
}

/// Probe templates are this binary's own litter; the real set's is shared.
async fn drop_template(name: &str) {
    let mut server = server_connection().await;
    for statement in [
        format!(r#"ALTER DATABASE "{name}" WITH IS_TEMPLATE false"#),
        format!(r#"DROP DATABASE "{name}" WITH (FORCE)"#),
    ] {
        sqlx::query(AssertSqlSafe(statement))
            .execute(&mut server)
            .await
            .expect("drop a probe template");
    }
}

async fn create_and_fill(pool: &PgPool, table: &str) {
    sqlx::query(AssertSqlSafe(format!("CREATE TABLE {table} (n int)")))
        .execute(pool)
        .await
        .expect("create a probe table");
    sqlx::query(AssertSqlSafe(format!("INSERT INTO {table} VALUES (1)")))
        .execute(pool)
        .await
        .expect("write a probe row");
}

#[tokio::test]
async fn two_migrated_databases_share_nothing() {
    let first = migrated_database().await;
    let second = migrated_database().await;
    let (first_pool, second_pool) = (first.pool().await, second.pool().await);

    create_and_fill(&first_pool, "isolation_probe_migrated").await;

    assert!(
        !has_table(&second_pool, "isolation_probe_migrated").await,
        "a table written in one migrated database is visible in another"
    );
}

#[tokio::test]
async fn two_empty_databases_share_nothing_and_carry_no_migrations() {
    let first = empty_database().await;
    let second = empty_database().await;
    let (first_pool, second_pool) = (first.pool().await, second.pool().await);

    assert_eq!(applied_versions(&first_pool).await, Vec::<i64>::new());
    create_and_fill(&first_pool, "isolation_probe_empty").await;

    assert!(
        !has_table(&second_pool, "isolation_probe_empty").await,
        "a table written in one empty database is visible in another"
    );
}

#[tokio::test]
async fn every_call_names_a_database_of_its_own() {
    let databases: Vec<TestDatabase> = vec![
        migrated_database().await,
        migrated_database().await,
        empty_database().await,
        empty_database().await,
    ];
    let server_database = server_options().get_database().map(str::to_owned);

    let names: HashSet<&str> = databases.iter().map(TestDatabase::name).collect();

    assert_eq!(
        names.len(),
        databases.len(),
        "two calls shared a name: {names:?}"
    );
    for database in &databases {
        assert_ne!(Some(database.name().to_owned()), server_database);
        assert!(database_exists(database.name()).await);
    }
}

#[tokio::test]
async fn a_migrated_database_carries_the_whole_migration_set() {
    let embedded: Vec<i64> = sqlx::migrate!("../../migrations")
        .iter()
        .map(|migration| migration.version)
        .collect();
    let database = migrated_database().await;

    let applied = applied_versions(&database.pool().await).await;

    assert!(!embedded.is_empty(), "the embedded migration set is empty");
    assert_eq!(applied, embedded);
}

#[tokio::test]
async fn dropping_the_handle_drops_the_database() {
    let database = migrated_database().await;
    let name = database.name().to_owned();
    // Held across the drop: a drop that waits for sessions to end, rather
    // than ending them, fails here.
    let pool = database.pool().await;
    sqlx::query("SELECT 1")
        .execute(&pool)
        .await
        .expect("use the database");
    assert!(database_exists(&name).await);

    drop(database);

    assert!(!database_exists(&name).await, "{name} outlived its handle");
    drop(pool);
}

#[tokio::test]
async fn a_panicking_test_still_drops_its_database() {
    let seen = Arc::new(Mutex::new(None::<String>));
    let slot = Arc::clone(&seen);

    let outcome = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build a runtime for the panicking test");
        runtime.block_on(async move {
            let database = empty_database().await;
            *slot.lock().expect("record the name") = Some(database.name().to_owned());
            panic!("a test failing while it holds a database");
        })
    })
    .join();

    assert!(outcome.is_err(), "the stand-in test was meant to panic");
    let name = seen
        .lock()
        .expect("read the name")
        .clone()
        .expect("the stand-in test reached its database");
    assert!(
        !database_exists(&name).await,
        "{name} outlived a panicking test"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_first_calls_all_succeed_on_one_template() {
    const CALLS: usize = 8;
    let migrator = Arc::new(fresh_migrator("concurrency_probe"));
    let template = template_name(&migrator);
    assert!(
        !database_exists(&template).await,
        "the probe set's template already exists"
    );
    // Released together, so every first call looks for the template before
    // any of them has built it.
    let start = Arc::new(Barrier::new(CALLS));

    let calls: Vec<_> = (0..CALLS)
        .map(|_| {
            let (migrator, start) = (Arc::clone(&migrator), Arc::clone(&start));
            tokio::spawn(async move {
                start.wait().await;
                migrated_database_from(&migrator).await
            })
        })
        .collect();
    let mut databases = Vec::new();
    let mut failures = 0;
    for call in calls {
        match call.await {
            Ok(database) => databases.push(database),
            Err(_) => failures += 1,
        }
    }

    assert_eq!(
        failures, 0,
        "{failures} of {CALLS} concurrent first calls failed"
    );
    for database in &databases {
        assert!(has_table(&database.pool().await, "concurrency_probe").await);
    }
    assert!(
        is_template(&template).await,
        "no template {template} after the calls"
    );
    drop(databases);
    drop_template(&template).await;
}

#[tokio::test]
async fn the_template_is_built_once_and_reused() {
    let migrator = fresh_migrator("reuse_probe");
    let template = template_name(&migrator);

    let first = migrated_database_from(&migrator).await;
    let built = template_oid(&template).await;
    let second = migrated_database_from(&migrator).await;
    let reused = template_oid(&template).await;

    assert!(
        built.is_some(),
        "no template {template} after the first call"
    );
    assert_eq!(built, reused, "the second call rebuilt the template");
    drop((first, second));
    drop_template(&template).await;
}

#[tokio::test]
async fn a_changed_migration_gets_its_own_template() {
    let marker = Uuid::now_v7().to_string();
    let before = migrator_with_sql(probe_sql("before_change", &marker));
    let after = migrator_with_sql(probe_sql("after_change", &marker));

    let old = migrated_database_from(&before).await;
    let new = migrated_database_from(&after).await;
    let pool = new.pool().await;

    assert!(
        has_table(&pool, "after_change").await,
        "the new set was not applied"
    );
    assert!(
        !has_table(&pool, "before_change").await,
        "the clone came from the stale template"
    );
    assert_ne!(template_name(&before), template_name(&after));
    drop((pool, old, new));
    drop_template(&template_name(&before)).await;
    drop_template(&template_name(&after)).await;
}

#[tokio::test]
async fn a_half_built_template_is_replaced_not_cloned() {
    // What a process killed mid-build leaves: the template's name on a
    // database that was never marked a template.
    let migrator = fresh_migrator("half_built_probe");
    let template = template_name(&migrator);
    let mut server = server_connection().await;
    sqlx::query(AssertSqlSafe(format!(r#"CREATE DATABASE "{template}""#)))
        .execute(&mut server)
        .await
        .expect("leave a half-built template");
    let leftover = PgPoolOptions::new()
        .connect_with(server_options().database(&template))
        .await
        .expect("connect to the half-built template");
    create_and_fill(&leftover, "killed_build_leftover").await;
    leftover.close().await;

    let database = migrated_database_from(&migrator).await;
    let pool = database.pool().await;

    assert!(has_table(&pool, "half_built_probe").await);
    assert!(
        !has_table(&pool, "killed_build_leftover").await,
        "the clone carries what the killed build left behind"
    );
    assert!(
        is_template(&template).await,
        "{template} was never finished"
    );
    drop(database);
    drop_template(&template).await;
}

#[test]
fn an_unset_server_url_is_refused() {
    let unset = std::panic::catch_unwind(|| server_options_from(None));

    assert!(unset.is_err(), "an unset server URL fell back to something");
}

#[test]
fn a_blank_server_url_is_refused() {
    let blank = std::panic::catch_unwind(|| server_options_from(Some("  ")));
    let given =
        std::panic::catch_unwind(|| server_options_from(Some("postgres://x:x@127.0.0.1:1/x")));

    assert!(blank.is_err(), "a blank server URL fell back to something");
    assert!(given.is_ok(), "a well-formed server URL was refused");
}

// --- Across processes -------------------------------------------------------
//
// Test binaries, nextest's process-per-test and cargo-mutants jobs share one
// server from separate processes, which no in-process test can stand in for.
// These re-run this binary's own tests as child processes.

/// Names the probe set a child process clones, so several race for one template.
const PROBE_MARKER_VAR: &str = "NETROLL_PROBE_MARKER";

/// Run on its own it clones a fresh probe set; run as a child by the tests
/// below, it clones the set they name.
#[tokio::test]
async fn a_process_clones_the_named_probe_set() {
    let named = std::env::var(PROBE_MARKER_VAR).ok();
    let marker = named.clone().unwrap_or_else(|| Uuid::now_v7().to_string());
    let migrator = migrator_with_sql(probe_sql("process_probe", &marker));
    let database = migrated_database_from(&migrator).await;

    assert!(has_table(&database.pool().await, "process_probe").await);
    if named.is_none() {
        drop(database);
        drop_template(&template_name(&migrator)).await;
    }
}

/// The smallest use of the server: a database, a connection, a query.
#[tokio::test]
async fn a_process_reaches_the_server() {
    let database = empty_database().await;
    let answer: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&database.pool().await)
        .await
        .expect("query the test database");

    assert_eq!(answer, 1);
}

#[tokio::test]
async fn concurrent_processes_build_one_template_and_reuse_it() {
    let marker = Uuid::now_v7().to_string();
    let template = template_name(&migrator_with_sql(probe_sql("process_probe", &marker)));
    let marked = [(PROBE_MARKER_VAR.to_owned(), marker.clone())];

    let racers = run_children("a_process_clones_the_named_probe_set", 4, &marked, &[]);
    let built = template_oid(&template).await;
    let latecomer = run_children("a_process_clones_the_named_probe_set", 1, &marked, &[]);
    let reused = template_oid(&template).await;

    assert_all_succeeded(&racers);
    assert_all_succeeded(&latecomer);
    assert!(
        built.is_some(),
        "no template {template} after the racing processes"
    );
    assert_eq!(built, reused, "a later process rebuilt the template");
    drop_template(&template).await;
}

#[test]
fn processes_running_the_same_test_at_once_do_not_collide() {
    let runs = run_children("dropping_the_handle_drops_the_database", 4, &[], &[]);

    assert_all_succeeded(&runs);
}

#[test]
fn a_process_without_the_server_url_refuses_every_fallback() {
    // Every other way a client finds a server points at the real one, so a
    // fallback to any of them would succeed where the helper must refuse.
    let fallbacks = libpq_environment();

    let refused = run_children(
        "a_process_reaches_the_server",
        1,
        &fallbacks,
        &[DATABASE_URL_VAR],
    );
    let control = run_children("a_process_reaches_the_server", 1, &[], &[]);

    assert_all_succeeded(&control);
    assert!(
        !refused[0].status.success(),
        "a process with no {DATABASE_URL_VAR} reached a server"
    );
}

fn run_children(test: &str, count: usize, set: &[(String, String)], unset: &[&str]) -> Vec<Output> {
    let binary = std::env::current_exe().expect("find this test binary");
    let children: Vec<_> = (0..count)
        .map(|_| {
            let mut command = Command::new(&binary);
            command
                .args(["--exact", test, "--test-threads=1", "--quiet"])
                .envs(set.iter().map(|(key, value)| (key, value)))
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for key in unset {
                command.env_remove(key);
            }
            command.spawn().expect("start a child test process")
        })
        .collect();
    children
        .into_iter()
        .map(|child| {
            child
                .wait_with_output()
                .expect("wait for a child test process")
        })
        .collect()
}

/// Whether a child process ran the one test it was asked for and passed it.
/// The exit status alone cannot say: libtest exits 0 when `--exact` matches
/// nothing, so the count comes from its result line.
fn ran_its_test_and_passed(output: &Output) -> bool {
    output.status.success()
        && String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed;")
}

fn assert_all_succeeded(outputs: &[Output]) {
    for output in outputs {
        assert!(
            ran_its_test_and_passed(output),
            "a child test process failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn a_child_that_matches_no_test_is_not_a_success() {
    let nothing_ran = run_children("no_test_has_this_name", 1, &[], &[]);
    let one_ran = run_children("a_process_reaches_the_server", 1, &[], &[]);
    let one_failed = run_children("a_process_reaches_the_server", 1, &[], &[DATABASE_URL_VAR]);

    assert!(
        !ran_its_test_and_passed(&nothing_ran[0]),
        "a child that ran no test counted as a pass"
    );
    assert!(ran_its_test_and_passed(&one_ran[0]));
    assert!(
        !ran_its_test_and_passed(&one_failed[0]),
        "a child whose test failed counted as a pass"
    );
}

/// The libpq variables and `DATABASE_URL`, all naming the per-run server.
fn libpq_environment() -> Vec<(String, String)> {
    let url = std::env::var(DATABASE_URL_VAR).expect("the per-run server's URL");
    let parsed = Url::parse(&url).expect("the per-run server's URL parses");
    vec![
        ("DATABASE_URL".to_owned(), url.clone()),
        (
            "PGHOST".to_owned(),
            parsed.host_str().expect("a host").to_owned(),
        ),
        (
            "PGPORT".to_owned(),
            parsed.port().expect("a port").to_string(),
        ),
        ("PGUSER".to_owned(), parsed.username().to_owned()),
        (
            "PGPASSWORD".to_owned(),
            parsed.password().unwrap_or_default().to_owned(),
        ),
        (
            "PGDATABASE".to_owned(),
            parsed.path().trim_start_matches('/').to_owned(),
        ),
    ]
}
