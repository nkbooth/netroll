// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The database every integration test runs on: its own, on the one server a
//! run shares (`scripts/dev-cargo.sh`, CI's service), cloned from a template
//! migrated once per migration set. Included by `#[path]`: in this crate by each
//! binary that needs a database, in `netroll-app` once, by its `support` module.
#![allow(
    dead_code,
    reason = "included into most test binaries, and each uses a subset"
)]

use std::str::FromStr;

use sha2::{Digest, Sha256};
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool, PgPoolOptions};
use sqlx::{AssertSqlSafe, Connection};
use uuid::Uuid;

/// The variable that carries the per-run server's admin URL.
pub const DATABASE_URL_VAR: &str = "NETROLL_TEST_DATABASE_URL";

/// The Postgres major production runs; the server a run starts must report it.
pub const PRODUCTION_MAJOR: &str = "18";

/// A database of the test's own on the per-run server, dropped with the handle.
pub struct TestDatabase {
    name: String,
    server: PgConnectOptions,
}

impl TestDatabase {
    /// The database's name on the server.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Options that connect to this database, for a test that builds its own pool.
    pub fn connect_options(&self) -> PgConnectOptions {
        self.server.clone().database(&self.name)
    }

    /// A URL naming this database, for a test that hands it to a child process.
    /// No password: the per-run server trusts every connection (see `Drop`).
    pub fn url(&self) -> String {
        format!(
            "postgres://{}@{}:{}/{}",
            self.server.get_username(),
            self.server.get_host(),
            self.server.get_port(),
            self.name
        )
    }

    /// A pool on this database with default settings.
    pub async fn pool(&self) -> PgPool {
        PgPoolOptions::new()
            .connect_with(self.connect_options())
            .await
            .expect("connect to the test database")
    }
}

impl Drop for TestDatabase {
    // A thread of its own because `#[tokio::test]` is current-thread: blocking
    // on the test's runtime from inside it panics. That runtime is blocked
    // meanwhile, so the server must authenticate without a client round trip
    // (trust, as dev-cargo.sh and CI run it): a pool connection stuck mid-way
    // through a password exchange holds the drop for authentication_timeout.
    fn drop(&mut self) {
        let server = self.server.clone();
        let name = self.name.clone();
        let outcome = std::thread::spawn(move || -> Result<(), String> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            runtime
                .block_on(drop_database(&server, &name))
                .map_err(|error| error.to_string())
        })
        .join();
        let failure = match outcome {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error,
            Err(_) => "the drop thread panicked".to_owned(),
        };
        // A second panic while unwinding aborts the process and hides the
        // test's own failure; the per-run server's removal is the backstop.
        if std::thread::panicking() {
            eprintln!("could not drop test database {}: {failure}", self.name);
        } else {
            panic!("could not drop test database {}: {failure}", self.name);
        }
    }
}

/// The `netroll-app` server binary, for a test that runs the real process
/// against its own database. Cargo sets the variable only for that package's
/// integration tests, so it is `None` in every other binary that includes this.
/// Read here because the fence allows no other test file a compile-time read.
pub fn server_binary() -> Option<&'static str> {
    option_env!("CARGO_BIN_EXE_netroll-app")
}

/// The variable that tells an instrumented binary where to write its counters.
const COVERAGE_PROFILE_VAR: &str = "LLVM_PROFILE_FILE";

/// The coverage variable and its value, when this run measures coverage. A child
/// started with a cleared environment needs it back, or its counters go to a
/// stray file in its working directory and its code is reported as never run.
/// Read here because the fence allows no other test file to read the environment.
pub fn coverage_environment() -> Option<(&'static str, std::ffi::OsString)> {
    std::env::var_os(COVERAGE_PROFILE_VAR).map(|pattern| (COVERAGE_PROFILE_VAR, pattern))
}

/// The server's connection options parsed from `url`; panics when it is
/// unset or blank, because no other server is the right one to fall back to.
pub fn server_options_from(url: Option<&str>) -> PgConnectOptions {
    let url = url
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| {
            panic!("{DATABASE_URL_VAR} is not set; run backend tests through scripts/dev-cargo.sh")
        });
    PgConnectOptions::from_str(url)
        .unwrap_or_else(|error| panic!("{DATABASE_URL_VAR} is not a Postgres URL: {error}"))
}

/// The per-run server's connection options, from the environment.
pub fn server_options() -> PgConnectOptions {
    server_options_from(std::env::var(DATABASE_URL_VAR).ok().as_deref())
}

/// A connection to the server's own maintenance database.
pub async fn server_connection() -> PgConnection {
    PgConnection::connect_with(&server_options())
        .await
        .expect("connect to the test server")
}

/// The template database name for `migrator`'s migration set. Keyed by every
/// migration's version and checksum, so an edited migration gets a new
/// template. `sqlx::migrate!` has no dependency edge on `migrations/`: a new
/// file reaches this key only after the including source is rebuilt.
pub fn template_name(migrator: &Migrator) -> String {
    format!("netroll_tpl_{}", &hex(&migration_set_hash(migrator))[..16])
}

/// A fresh database carrying `migrator`'s migrations.
pub async fn migrated_database_from(migrator: &Migrator) -> TestDatabase {
    let server = server_options();
    let admin = admin_pool(&server).await;
    let template = ensure_template(&admin, &server, migrator).await;
    let database = create_database(&admin, server, Some(&template)).await;
    admin.close().await;
    database
}

/// A fresh database carrying the whole embedded migration set.
pub async fn migrated_database() -> TestDatabase {
    migrated_database_from(&sqlx::migrate!("../../migrations")).await
}

/// A fresh database with no migrations applied.
pub async fn empty_database() -> TestDatabase {
    let server = server_options();
    let admin = admin_pool(&server).await;
    let database = create_database(&admin, server, None).await;
    admin.close().await;
    database
}

// One session, as a pool: the advisory lock is per session, and a `&PgPool`
// executor keeps the helper's futures `Send` under a multi-thread runtime,
// where a `&mut PgConnection` one does not.
async fn admin_pool(server: &PgConnectOptions) -> PgPool {
    PgPoolOptions::new()
        .max_connections(1)
        .connect_with(server.clone())
        .await
        .expect("connect to the test server")
}

fn migration_set_hash(migrator: &Migrator) -> Vec<u8> {
    let mut hasher = Sha256::new();
    for migration in migrator.iter() {
        hasher.update(migration.version.to_le_bytes());
        hasher.update(&*migration.checksum);
    }
    hasher.finalize().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

// Under an advisory lock, so concurrent binaries, nextest processes and
// cargo-mutants jobs wait for the first to build the template.
async fn ensure_template(admin: &PgPool, server: &PgConnectOptions, migrator: &Migrator) -> String {
    let template = template_name(migrator);
    let hash = migration_set_hash(migrator);
    let lock_key = i64::from_le_bytes(hash[..8].try_into().expect("a sha-256 has 8 bytes"));
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(lock_key)
        .execute(admin)
        .await
        .expect("take the template lock");

    let is_template: Option<bool> =
        sqlx::query_scalar("SELECT datistemplate FROM pg_database WHERE datname = $1")
            .bind(&template)
            .fetch_optional(admin)
            .await
            .expect("look for the template");
    if is_template != Some(true) {
        build_template(admin, server, migrator, &template, is_template.is_some()).await;
    }

    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(lock_key)
        .execute(admin)
        .await
        .expect("release the template lock");
    template
}

// A half-built template from a killed process is replaced, never cloned.
async fn build_template(
    admin: &PgPool,
    server: &PgConnectOptions,
    migrator: &Migrator,
    template: &str,
    half_built: bool,
) {
    if half_built {
        execute(admin, format!(r#"DROP DATABASE "{template}" WITH (FORCE)"#)).await;
    }
    execute(admin, format!(r#"CREATE DATABASE "{template}""#)).await;
    let connection = admin_pool(&server.clone().database(template)).await;
    migrator
        .run(&connection)
        .await
        .expect("migrate the template");
    // CREATE DATABASE … TEMPLATE refuses a source anyone is connected to.
    connection.close().await;
    execute(
        admin,
        format!(r#"ALTER DATABASE "{template}" WITH IS_TEMPLATE true ALLOW_CONNECTIONS false"#),
    )
    .await;
}

async fn create_database(
    admin: &PgPool,
    server: PgConnectOptions,
    template: Option<&str>,
) -> TestDatabase {
    // Unique per call, not per test path: two cargo-mutants jobs run the same
    // test on one server at once.
    let name = format!("netroll_t_{}", Uuid::now_v7().simple());
    let statement = match template {
        Some(template) => format!(r#"CREATE DATABASE "{name}" TEMPLATE "{template}""#),
        None => format!(r#"CREATE DATABASE "{name}""#),
    };
    execute(admin, statement).await;
    TestDatabase { name, server }
}

async fn drop_database(server: &PgConnectOptions, name: &str) -> Result<(), sqlx::Error> {
    let mut admin = PgConnection::connect_with(server).await?;
    // FORCE ends any session a pool or background task still holds.
    sqlx::query(AssertSqlSafe(format!(
        r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#
    )))
    .execute(&mut admin)
    .await?;
    admin.close().await
}

async fn execute(admin: &PgPool, statement: String) {
    sqlx::query(AssertSqlSafe(statement.clone()))
        .execute(admin)
        .await
        .unwrap_or_else(|error| panic!("{statement}: {error}"));
}
