// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The integration tests must run on the Postgres that ships, to the digest. Two
//! drifts break that silently: the server a test run starts falling out of step
//! with the configs that deploy the app, and a test reaching a database around
//! the helper.

#[path = "support/postgres.rs"]
mod support_postgres;
#[path = "support/repo_root.rs"]
mod support_repo_root;

use std::path::{Path, PathBuf};

use support_postgres::PRODUCTION_MAJOR;
use support_repo_root::read_repo_file;

/// The script that starts every local test run's server.
const DEV_CARGO: &str = "scripts/dev-cargo.sh";

/// The one line of `DEV_CARGO` that names its server's image.
const DEV_CARGO_IMAGE_LINE: &str = "readonly TEST_POSTGRES_IMAGE=";

/// The script that starts a database for the built image's health check.
const RESUME_CHECK: &str = "scripts/resume-check.sh";

/// CI's workflow: the services of the test job, the coverage job, which runs the
/// same tests, and the deploy smoke.
const CI_WORKFLOW: &str = ".github/workflows/ci.yml";

/// The setting that tells the Postgres image how clients authenticate.
const AUTH_METHOD: &str = "POSTGRES_HOST_AUTH_METHOD";

/// Ways a test can reach a database other than through the helper: libpq's
/// environment defaults, or a per-test database of sqlx's own making. Split so
/// this file's own source never matches what it searches for.
const HELPER_BYPASSES: [&str; 4] = [
    concat!("PgConnectOptions::", "new("),
    concat!("PgConnectOptions::", "new_without_pgpass("),
    concat!("PgConnectOptions::", "default("),
    concat!("sqlx::", "test"),
];

/// The environment module. A path into it is refused whatever it names, so an
/// imported `var` cannot slip past a search for the qualified call.
const ENV_MODULE: &str = concat!("env", "::");

/// The one item of `ENV_MODULE` a test may name: it reads no variable a
/// database could be found through.
const ENV_ALLOWED: &str = "temp_dir";

/// Any compile-time environment read, `option_env!` included.
const COMPILE_TIME_ENV_READ: &str = concat!("env", "!(");

/// The only compile-time environment read a test may make.
const MANIFEST_DIR_READ: &str = concat!("env!(", "\"CARGO_MANIFEST_DIR\")");

/// A Postgres URL in a test must carry these placeholder credentials on
/// loopback, at any port: the tests that prove a dead or black-holed pool
/// fails need one, and nothing else does.
const PLACEHOLDER_URL: &str = "x:x@127.0.0.1:";

/// Whether `name`, an image reference's last path segment, is the `postgres`
/// repository under any tag or digest. `postgres-exporter` and `postgresql`
/// are other repositories.
fn names_postgres(name: &str) -> bool {
    name.split([':', '@']).next() == Some("postgres")
}

/// Every `image:` value in `source` whose repository is `postgres`, with any
/// registry prefix kept, so `docker.io/library/postgres:18` still counts.
/// Whatever the tag: an untagged or `latest` image is a drift to report, not
/// one to overlook.
fn postgres_images(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter_map(|line| line.trim().strip_prefix("image:"))
        .map(str::trim)
        .filter(|image| image.rsplit('/').next().is_some_and(names_postgres))
        .collect()
}

/// Whether `name` carries a tag after its colon. A script names its images
/// tagged; `postgres:` with nothing after it is prose, such as a status label.
fn has_tag(name: &str) -> bool {
    name.split_once(':').is_some_and(|(_, tag)| !tag.is_empty())
}

/// Every Postgres image `script` names anywhere, as `name:tag` tokens, the
/// default of a `${VAR:-image}` expansion included. URLs such as
/// `postgres://postgres:postgres@…`, a bare `postgres` (a user, a password) and
/// an untagged `postgres:` (a status label) are not images.
fn script_postgres_images(script: &str) -> Vec<&str> {
    script
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '=' | '(' | ')' | '{' | '}'))
        .map(|token| {
            token
                .rsplit_once(":-")
                .map_or(token, |(_, default)| default)
        })
        .filter(|token| !token.contains("://"))
        .filter(|token| {
            token
                .rsplit('/')
                .next()
                .is_some_and(|name| has_tag(name) && names_postgres(name))
        })
        .collect()
}

/// The image on `DEV_CARGO_IMAGE_LINE`, when the script has exactly that line.
fn dev_cargo_declared_image(script: &str) -> Vec<&str> {
    script
        .lines()
        .filter_map(|line| line.trim().strip_prefix(DEV_CARGO_IMAGE_LINE))
        .map(|value| value.trim().trim_matches('"'))
        .collect()
}

/// `image` without the Docker Hub prefixes that name the same image.
fn short_name(image: &str) -> &str {
    image
        .strip_prefix("docker.io/library/")
        .or_else(|| image.strip_prefix("library/"))
        .unwrap_or(image)
}

/// The major version of `image`, when it names a Postgres release and a whole
/// digest: `postgres:18.7@sha256:…`. A variant such as
/// `18.7-alpine` has another collation, so it is not one.
fn pinned_major(image: &str) -> Option<&str> {
    let (tag, digest) = short_name(image)
        .strip_prefix("postgres:")?
        .split_once("@sha256:")?;
    let (major, minor) = tag.split_once('.')?;
    let released = [major, minor]
        .iter()
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    let resolved = digest.len() == 64 && digest.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
    (released && resolved).then_some(major)
}

/// The one image every carrier must name: the server `DEV_CARGO` starts.
fn tested_image(script: &str) -> &str {
    dev_cargo_declared_image(script)
        .first()
        .map_or("", |image| short_name(image))
}

/// How many times `source` sets the server's authentication to trust, in a
/// shell (`=`) or YAML (`:`) carrier. A commented-out setting sets nothing.
fn trust_auth_settings(source: &str) -> usize {
    let (shell, yaml) = (
        format!("{AUTH_METHOD}=trust"),
        format!("{AUTH_METHOD}: trust"),
    );
    source
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter(|line| *line == yaml || line.split_whitespace().any(|token| token == shell))
        .count()
}

#[test]
fn the_test_server_is_the_image_every_config_carrier_runs() {
    let script = read_repo_file(DEV_CARGO);
    let tested = tested_image(&script);
    let major = format!("postgres:{PRODUCTION_MAJOR}");
    let carriers = [
        ("compose.yaml", 1, tested),
        ("deploy/compose.prod.yml", 1, tested),
        (CI_WORKFLOW, 3, tested),
        // The major alone: a digest in a self-hoster's copy would go stale.
        ("docs/self-hosting/quickstart.md", 1, major.as_str()),
    ];

    for (name, expected, production) in carriers {
        let source = read_repo_file(name);
        let images = postgres_images(&source);
        // A count, not "every one matches": a carrier that lost its image would
        // otherwise agree vacuously.
        assert_eq!(
            images.len(),
            expected,
            "{name} should name the postgres image {expected} time(s), found {images:?}"
        );
        for image in images {
            assert_eq!(
                short_name(image),
                production,
                "{name} runs {image}, not the {production} the tests are held to; \
                 move {DEV_CARGO} and every carrier together"
            );
        }
    }
}

#[test]
fn dev_cargo_starts_the_production_image_and_no_other() {
    let script = read_repo_file(DEV_CARGO);

    let declared = dev_cargo_declared_image(&script);
    let named = script_postgres_images(&script);

    assert_eq!(
        declared.len(),
        1,
        "{DEV_CARGO} must name its server on exactly one `{DEV_CARGO_IMAGE_LINE}` line"
    );
    assert_eq!(
        pinned_major(declared[0]),
        Some(PRODUCTION_MAJOR),
        "{DEV_CARGO} must start a {PRODUCTION_MAJOR} release by digest, not {}",
        declared[0]
    );
    assert_eq!(
        named.len(),
        1,
        "{DEV_CARGO} names a postgres image outside its declared line: {named:?}"
    );
}

#[test]
fn resume_check_starts_the_production_image_and_no_other() {
    let dev_cargo = read_repo_file(DEV_CARGO);
    let script = read_repo_file(RESUME_CHECK);

    let named: Vec<&str> = script_postgres_images(&script)
        .into_iter()
        .map(short_name)
        .collect();

    assert_eq!(named, [tested_image(&dev_cargo)]);
}

#[test]
fn only_a_release_with_a_digest_has_a_pinned_major() {
    let digest = format!("sha256:{}", "a".repeat(64));
    let pinned = [
        format!("postgres:18.7@{digest}"),
        format!("docker.io/library/postgres:18.7@{digest}"),
    ];
    let unpinned = [
        "postgres:18".to_owned(),
        "postgres:18.7".to_owned(),
        format!("postgres@{digest}"),
        format!("postgres:18@{digest}"),
        format!("postgres:latest@{digest}"),
        format!("postgres:18.7-alpine@{digest}"),
        format!("postgres:18.@{digest}"),
        "postgres:18.7@sha256:abc".to_owned(),
        format!("postgres:18.7@sha256:{}", "g".repeat(64)),
        format!("postgres:18.7@sha256:{}", "A".repeat(64)),
        format!("bitnami/postgres:18.7@{digest}"),
    ];

    for image in &pinned {
        assert_eq!(pinned_major(image), Some("18"), "{image}");
    }
    assert_eq!(pinned_major(&format!("postgres:19.0@{digest}")), Some("19"));
    for image in &unpinned {
        assert_eq!(pinned_major(image), None, "{image}");
    }
}

#[test]
fn every_carrier_that_starts_a_test_server_sets_trust_auth() {
    // A handle drops its database from a thread that blocks the test's runtime;
    // on a server that challenges for a password that drop stalls, it does not fail.
    for (carrier, expected) in [(DEV_CARGO, 1), (CI_WORKFLOW, 2)] {
        assert_eq!(
            trust_auth_settings(&read_repo_file(carrier)),
            expected,
            "{carrier} should set trust auth on its test server {expected} time(s)"
        );
    }
}

#[test]
fn only_a_live_trust_setting_counts_as_trust_auth() {
    assert_eq!(
        trust_auth_settings(&format!("-e {AUTH_METHOD}=trust \\")),
        1
    );
    assert_eq!(trust_auth_settings(&format!("    {AUTH_METHOD}: trust")), 1);
    assert_eq!(
        trust_auth_settings(&format!("    {AUTH_METHOD}: scram-sha-256")),
        0
    );
    assert_eq!(trust_auth_settings("# trust auth, as dev-cargo runs it"), 0);
    assert_eq!(
        trust_auth_settings(&format!("# -e {AUTH_METHOD}=trust \\")),
        0
    );
    assert_eq!(
        trust_auth_settings(&format!("    # {AUTH_METHOD}: trust")),
        0
    );
}

#[test]
fn a_carrier_image_counts_whatever_its_tag() {
    let postgres = [
        "image: postgres:latest",
        "image: postgres",
        "image: docker.io/library/postgres:alpine",
    ];
    let others = [
        "image: redis:8",
        "image: postgres-exporter:1",
        "image: bitnami/postgresql:16",
    ];

    assert_eq!(postgres_images(&postgres.join("\n")).len(), 3);
    assert_eq!(postgres_images(&others.join("\n")).len(), 0);
}

#[test]
fn a_script_image_counts_whatever_its_tag_and_nothing_else_does() {
    let default = concat!("IMAGE=\"${OVERRIDE:-docker.io/library/", "postgres:18}\"");

    assert_eq!(
        script_postgres_images("podman run -d postgres:alpine"),
        ["postgres:alpine"]
    );
    assert_eq!(
        script_postgres_images("podman run -d postgres:18-alpine"),
        ["postgres:18-alpine"]
    );
    assert_eq!(
        script_postgres_images(default),
        ["docker.io/library/postgres:18"]
    );
    for not_an_image in [
        r#"-e URL="postgres://postgres:postgres@127.0.0.1:$port/postgres""#,
        "postgres://postgres:postgres@127.0.0.1:5432",
        "pg_isready -U postgres",
        "-e POSTGRES_PASSWORD=postgres",
        // A status label, as resume-check.sh prints: a colon with no tag is no image.
        r#"fail "image/postgres: could not start $POSTGRES_IMAGE""#,
    ] {
        assert_eq!(
            script_postgres_images(not_an_image).len(),
            0,
            "{not_an_image}"
        );
    }
}

#[test]
fn every_way_around_the_helper_is_a_bypass() {
    let ways = [
        concat!("let options = PgConnectOptions::", "new();"),
        concat!("let options = PgConnectOptions::", "default();"),
        concat!("let options = PgConnectOptions::", "new_without_pgpass();"),
        concat!("let url = std::env::", "var(\"DATABASE_URL\");"),
        concat!("for (key, value) in std::env::", "vars() {}"),
        concat!("for (key, value) in std::env::", "vars_os() {}"),
        concat!("use std::env::", "var;"),
        concat!("use std::env::", "{var, var_os};"),
        concat!("let url = option_", "env!(\"DATABASE_URL\");"),
        concat!("#[sqlx::", "test]"),
        concat!("#[sqlx::", "test(migrations = \"../../migrations\")]"),
    ];

    let unseen: Vec<&str> = ways
        .into_iter()
        .filter(|way| bypasses_in(way).is_empty())
        .collect();

    assert!(unseen.is_empty(), "not refused: {unseen:#?}");
}

#[test]
fn what_a_test_may_do_is_not_a_bypass() {
    let allowed = [
        "let pool = database.pool().await;",
        concat!("let dir = std::env::", "temp_dir().join(\"avatars\");"),
        concat!("let here = Path::new(env!(", "\"CARGO_MANIFEST_DIR\"));"),
        concat!("connect_lazy(\"postgres", "://x:x@127.0.0.1:1/x\")"),
    ];

    for source in allowed {
        assert_eq!(bypasses_in(source), Vec::<String>::new(), "{source}");
    }
}

/// Every `.rs` file under `dirs`, recursively.
fn rust_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = dirs.to_vec();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("read a test directory") {
            let path = entry.expect("read a directory entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                found.push(path);
            }
        }
    }
    found
}

/// The ways `source` reaches a database around the helper, by kind.
fn bypasses_in(source: &str) -> Vec<String> {
    let mut found: Vec<String> = HELPER_BYPASSES
        .iter()
        .filter(|bypass| source.contains(*bypass))
        .map(|bypass| (*bypass).to_owned())
        .collect();
    let reads_environment = source
        .match_indices(ENV_MODULE)
        .any(|(at, _)| !source[at + ENV_MODULE.len()..].starts_with(ENV_ALLOWED));
    if reads_environment {
        found.push("an environment read".to_owned());
    }
    if source
        .replace(MANIFEST_DIR_READ, "")
        .contains(COMPILE_TIME_ENV_READ)
    {
        found.push("a compile-time env read".to_owned());
    }
    for scheme in [concat!("postgres", "://"), concat!("postgresql", "://")] {
        let reachable = source
            .match_indices(scheme)
            .any(|(at, _)| !source[at + scheme.len()..].starts_with(PLACEHOLDER_URL));
        if reachable {
            found.push(format!("a {scheme} URL"));
        }
    }
    found
}

/// The files among `files`, other than `exempt`, that reach a database
/// without going through the helper, with what each does.
fn bypassing_files(files: &[PathBuf], exempt: &[PathBuf]) -> Vec<(PathBuf, Vec<String>)> {
    files
        .iter()
        .filter(|path| !exempt.contains(path))
        .filter_map(|path| {
            let source = std::fs::read_to_string(path).expect("read a test file");
            let found = bypasses_in(&source);
            (!found.is_empty()).then(|| (path.clone(), found))
        })
        .collect()
}

fn test_dirs_and_exemptions() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let adapters = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let test_dirs = vec![
        adapters.join("tests"),
        adapters.join("../netroll-app/tests"),
    ];
    // The helper, the repo-root reader, the helper's own tests (which re-run
    // themselves with a changed environment), and this fence.
    let exempt = [
        "tests/support/postgres.rs",
        "tests/support/repo_root.rs",
        "tests/support_postgres.rs",
        "tests/conventions_test_postgres_image.rs",
    ]
    .iter()
    .map(|path| adapters.join(path))
    .collect();
    (test_dirs, exempt)
}

#[test]
fn no_test_reaches_a_database_around_the_helper() {
    // Walked at run time, not listed: a new test file cannot slip past a walk.
    let (test_dirs, exempt) = test_dirs_and_exemptions();

    let files = rust_files(&test_dirs);
    // One file from the second root too: the exemptions all sit under the first.
    let reached = exempt
        .iter()
        .cloned()
        .chain([test_dirs[1].join("csp_policy.rs")]);
    for path in reached {
        assert!(
            files.contains(&path),
            "the walk never reached {}; the walk itself is broken",
            path.display()
        );
    }

    let bypassing = bypassing_files(&files, &exempt);
    assert!(
        bypassing.is_empty(),
        "{} test file(s) reach a database around tests/support/postgres.rs: {bypassing:#?}",
        bypassing.len()
    );
}

#[test]
fn neither_crate_depends_on_a_container_runtime_for_its_tests() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");

    for name in ["netroll-adapters", "netroll-app"] {
        let manifest_path = crates.join(name).join("Cargo.toml");
        let manifest = std::fs::read_to_string(&manifest_path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", manifest_path.display()));

        assert!(
            !manifest.contains(concat!("test", "containers")),
            "{name} depends on testcontainers again; tests share the run's server"
        );
    }
}
