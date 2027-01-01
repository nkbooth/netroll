// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The app reaches storage through the domain's ports. `sqlx` and the Postgres
//! repositories are named only where the server is put together, so a handler can
//! be tested without a database and the adapter can change alone.

mod support;

use std::collections::BTreeSet;

use support::source_scan::{
    at_line, code_only, enclosing_function, mentions, source_files, source_files_of, starts,
};

// Every place under `src/` that may name `sqlx`, as (file, function). The one
// whole file is the process entry point, which migrates the database.
const SQLX_SITES: [(&str, Option<&str>); 4] = [
    ("main.rs", None),
    ("config.rs", Some("pool_options")),
    ("state.rs", Some("AppState::new")),
    ("state.rs", Some("AppState::for_production")),
];

// The one function that names the Postgres repositories.
const REPOSITORY_SITE: (&str, &str) = ("state.rs", "AppState::new");

// The wire helpers that live beside the payload serializer in the adapter, and
// the files that import them. They turn a stored outcome into its wire shape and
// reach no database.
const WIRE_HELPERS: [(&str, &[&str]); 5] = [
    (
        "delivery.rs",
        &["OutcomeHistoryItemWire", "outcome_history_wire"],
    ),
    ("http/net_sessions/roll_call.rs", &["outcome_from_wire"]),
    (
        "http/net_sessions/views.rs",
        &[
            "OutcomeHistoryItemWire",
            "outcome_history_wire",
            "outcome_wire",
        ],
    ),
    ("ws/protocol.rs", &["to_payload"]),
    (
        "ws/protocol/fold_parity.rs",
        &["outcome_history_wire", "outcome_wire"],
    ),
];
const WIRE_HELPER_IMPORT: &str = "use netroll_adapters::pg::session_events::";

// Every mention of `sqlx` outside its sites, and every site with none left.
fn sqlx_breaches(files: &[(String, String)]) -> Vec<String> {
    let mut used = BTreeSet::new();
    let mut breaches = Vec::new();
    for (file, source) in files {
        let chars: Vec<char> = code_only(source).chars().collect();
        for at in mentions(&chars, "sqlx") {
            let function = enclosing_function(&chars, at);
            let site = SQLX_SITES.iter().find(|(allowed, name)| {
                allowed == file && name.is_none_or(|name| function.as_deref() == Some(name))
            });
            match site {
                Some(site) => {
                    used.insert(site);
                }
                None => breaches.push(format!("{} names sqlx", at_line(file, &chars, at))),
            }
        }
    }
    let unused = SQLX_SITES
        .iter()
        .filter(|site| !used.contains(site))
        .map(|site| format!("{site:?} no longer names sqlx: drop its entry"));
    breaches.extend(unused);
    breaches
}

// The names a wire-helper import at `at` brings in, or `None` when the mention
// is anything else.
fn imported_helpers(chars: &[char], at: usize) -> Option<BTreeSet<String>> {
    let prefix = WIRE_HELPER_IMPORT.chars().count();
    let start = at.checked_sub("use netroll_adapters::".len())?;
    if !starts(chars, start, WIRE_HELPER_IMPORT) {
        return None;
    }
    let list: String = chars[start + prefix..]
        .iter()
        .take_while(|c| **c != ';')
        .collect();
    Some(
        list.trim_matches(['{', '}'])
            .split(',')
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .collect(),
    )
}

// Every way a file reaches the adapter's Postgres module other than building the
// state or importing the wire helpers listed for it, and every stale entry.
fn repository_breaches(files: &[(String, String)]) -> Vec<String> {
    let mut site_used = false;
    let mut found: BTreeSet<(String, String)> = BTreeSet::new();
    let mut breaches = Vec::new();
    for (file, source) in files {
        let chars: Vec<char> = code_only(source).chars().collect();
        for at in mentions(&chars, "pg") {
            let function = enclosing_function(&chars, at);
            if (file.as_str(), function.as_deref()) == (REPOSITORY_SITE.0, Some(REPOSITORY_SITE.1))
            {
                site_used = true;
            } else if let Some(names) = imported_helpers(&chars, at) {
                found.extend(names.into_iter().map(|name| (file.clone(), name)));
            } else {
                breaches.push(format!(
                    "{} names the Postgres module",
                    at_line(file, &chars, at)
                ));
            }
        }
    }
    let listed: BTreeSet<(String, String)> = WIRE_HELPERS
        .iter()
        .flat_map(|(file, names)| names.iter().map(|n| ((*file).to_owned(), (*n).to_owned())))
        .collect();
    breaches.extend(
        found
            .difference(&listed)
            .map(|(file, name)| format!("{file} imports {name}, which is not a listed helper")),
    );
    breaches.extend(
        listed
            .difference(&found)
            .map(|(file, name)| format!("{file} no longer imports {name}: drop its entry")),
    );
    if !site_used {
        breaches.push(format!("{REPOSITORY_SITE:?} builds no repository"));
    }
    breaches
}

#[test]
fn only_the_composition_root_names_sqlx() {
    let breaches = sqlx_breaches(&source_files());
    assert!(
        breaches.is_empty(),
        "take a port from `netroll_domain::ports` instead:\n{}",
        breaches.join("\n")
    );
}

#[test]
fn only_the_composition_root_names_a_postgres_repository() {
    let breaches = repository_breaches(&source_files());
    assert!(
        breaches.is_empty(),
        "take a port from `netroll_domain::ports` instead:\n{}",
        breaches.join("\n")
    );
}

// The adapter files that could give a repository a name the scan above would not
// see. Outside the Postgres module any mention of it counts, a private one too:
// an alias, a field, a return type and a renamed import all reach the app alike.
fn second_names(adapter: &[(String, String)]) -> Vec<&String> {
    adapter
        .iter()
        .filter(|(file, source)| {
            let code = code_only(source);
            code.contains("pub use ")
                || (!is_postgres_module(file) && names_the_postgres_module(file, &code))
        })
        .map(|(file, _)| file)
        .collect()
}

fn is_postgres_module(file: &str) -> bool {
    file == "pg.rs" || file.starts_with("pg/")
}

// The crate root has to declare the module, and that is the one mention allowed.
fn names_the_postgres_module(file: &str, code: &str) -> bool {
    const DECLARATION: &str = "pub mod pg;";
    let chars: Vec<char> = code.chars().collect();
    mentions(&chars, "pg").into_iter().any(|at| {
        let declares = at
            .checked_sub("pub mod ".len())
            .is_some_and(|start| starts(&chars, start, DECLARATION));
        !(file == "lib.rs" && declares)
    })
}

#[test]
fn the_adapter_gives_no_repository_a_second_name() {
    let adapter = source_files_of("netroll-adapters");
    assert!(adapter.iter().any(|(file, _)| file == "pg/accounts.rs"));
    let renamed = second_names(&adapter);
    assert!(
        renamed.is_empty(),
        "a second name hides a repository from the scan above: {renamed:?}"
    );
}

// ---------------------------------------------------------------------------
// The scans themselves, on a small tree that meets both rules
// ---------------------------------------------------------------------------

const STATE: &str = "
impl AppState {
    pub fn new(pool: sqlx::PgPool) -> Self {
        use netroll_adapters::pg::accounts::AccountRepo;
        Self { accounts: Arc::new(AccountRepo::new(pool)) }
    }
    pub fn for_production(pool: sqlx::PgPool) -> Self { Self::new(pool) }
    pub fn with_clock(self) -> Self { self }
}
";

fn clean_tree() -> Vec<(String, String)> {
    let helpers = WIRE_HELPERS.iter().map(|(file, names)| {
        (
            *file,
            format!("{WIRE_HELPER_IMPORT}{{{}}};", names.join(", ")),
        )
    });
    [
        ("main.rs", "fn main() { sqlx::migrate!(); }".to_owned()),
        (
            "config.rs",
            "pub fn pool_options() -> sqlx::postgres::PgPoolOptions { todo!() }".to_owned(),
        ),
        ("state.rs", STATE.to_owned()),
    ]
    .into_iter()
    .chain(helpers)
    .map(|(file, source)| (file.to_owned(), source))
    .collect()
}

fn clean_tree_with(file: &str, source: &str) -> Vec<(String, String)> {
    let mut tree = clean_tree();
    tree.push((file.to_owned(), source.to_owned()));
    tree
}

fn clean_tree_replacing(file: &str, source: &str) -> Vec<(String, String)> {
    let mut tree = clean_tree();
    tree.retain(|(path, _)| path != file);
    tree.push((file.to_owned(), source.to_owned()));
    tree
}

#[test]
fn a_tree_that_meets_both_rules_has_no_breach() {
    assert_eq!(sqlx_breaches(&clean_tree()), Vec::<String>::new());
    assert_eq!(repository_breaches(&clean_tree()), Vec::<String>::new());
}

#[test]
fn prose_that_names_sqlx_or_a_repository_is_not_a_breach() {
    let tree = clean_tree_with(
        "finalizer.rs",
        "/// Unlike `sqlx::Error`, or `netroll_adapters::pg::accounts::AccountRepo`.
         fn tick() { /* sqlx, pg */ let _ = \"sqlx pg\"; let _pgx = sqlx_like(); let my_pg = unsqlx; }",
    );
    assert_eq!(sqlx_breaches(&tree), Vec::<String>::new());
    assert_eq!(repository_breaches(&tree), Vec::<String>::new());
}

fn adapter_file(file: &str, source: &str) -> Vec<(String, String)> {
    vec![(file.to_owned(), source.to_owned())]
}

#[test]
fn every_second_name_for_a_repository_is_a_breach() {
    // Each names something of the Postgres module without the scan above seeing
    // it, most of them a repository. The re-export inside the module would be
    // seen, but that ban has no exception.
    let accepted: Vec<&str> = [
        ("lib.rs", "pub mod pg;\npub use pg::accounts::AccountRepo;"),
        ("pg.rs", "pub mod accounts;\npub use accounts::AccountRepo;"),
        (
            "lib.rs",
            "pub mod pg;\npub type Accounts = pg::accounts::AccountRepo;",
        ),
        (
            "lib.rs",
            "pub mod pg;\npub type Paged<T>\n    = pg::Page<T>;",
        ),
        (
            "stores.rs",
            "pub fn accounts(pool: Pool) -> crate::pg::accounts::AccountRepo { todo!() }",
        ),
        (
            "stores.rs",
            "pub struct Stores { pub accounts: crate::pg::accounts::AccountRepo }",
        ),
        (
            "pg_stores.rs",
            "use crate::pg as store;\npub type Accounts = store::accounts::AccountRepo;",
        ),
        (
            "stores.rs",
            "use crate::pg::accounts::AccountRepo as Accounts;\npub static NAME: fn(Pool) -> Accounts = Accounts::new;",
        ),
    ]
    .into_iter()
    .filter(|(file, source)| second_names(&adapter_file(file, source)).is_empty())
    .map(|(_, source)| source)
    .collect();
    assert_eq!(accepted, Vec::<&str>::new());
}

#[test]
fn an_adapter_file_that_gives_no_second_name_is_not_a_breach() {
    for (file, source) in [
        ("lib.rs", "pub mod crypto;\npub mod pg;"),
        (
            "lib.rs",
            "// pub type Accounts = pg::accounts::AccountRepo;\npub mod pg; /* pub use pg::x */",
        ),
        // A public alias that names no repository is an ordinary type.
        (
            "mail.rs",
            "pub type Sent = Vec<String>;\nfn pg_like() { let my_pg = \"pg\"; }",
        ),
        // Inside the module any path to the item still has `pg` in it.
        (
            "pg/accounts.rs",
            "use super::fault::storage_error;\npub type Row = (Uuid, String);\nuse crate::pg::decode;",
        ),
        (
            "pg.rs",
            "pub mod accounts;\nmod fault;\nuse crate::pg::accounts::Row;\npub(crate) type Rows = Vec<Row>;",
        ),
    ] {
        assert_eq!(
            second_names(&adapter_file(file, source)),
            Vec::<&String>::new(),
            "{file}: {source}"
        );
    }
}

#[test]
fn every_way_to_name_sqlx_outside_its_sites_is_a_breach() {
    for source in [
        "use sqlx::Error;",
        "use sqlx as db;",
        "use {sqlx::Error, uuid::Uuid};",
        "extern crate sqlx;",
        "#[cfg(test)]\nmod tests { fn f(_: sqlx::Error) {} }",
        "fn pool_options(_: sqlx::PgPool) {}",
        "impl AppState { fn new(_: sqlx::PgPool) {} }",
        "const A: &std::ffi::CStr = cr#\"\"\"#; fn f(_: sqlx::Error) {}",
    ] {
        let breaches = sqlx_breaches(&clean_tree_with("finalizer.rs", source));
        assert_eq!(breaches.len(), 1, "{source}: {breaches:?}");
        assert!(breaches[0].starts_with("finalizer.rs:"), "{breaches:?}");
    }
}

#[test]
fn a_site_covers_its_own_function_and_no_other_code_in_the_file() {
    for extra in [
        "use sqlx::PgPool;",
        "fn new(_: sqlx::PgPool) {}",
        "impl Other { fn new(_: sqlx::PgPool) {} }",
        "impl AppState { fn with_pool(_: sqlx::PgPool) {} }",
        "mod inner { impl AppState { fn new(_: sqlx::PgPool) {} } }",
        "trait T { fn for_production(_: sqlx::PgPool) {} }",
    ] {
        let source = format!("{STATE}{extra}");
        let breaches = sqlx_breaches(&clean_tree_replacing("state.rs", &source));
        assert_eq!(breaches.len(), 1, "{extra}: {breaches:?}");
    }
}

#[test]
fn the_state_covers_its_own_constructor_and_no_other_code() {
    for (file, source) in [
        (
            "state.rs",
            "use netroll_adapters::pg::accounts::AccountRepo;",
        ),
        (
            "state.rs",
            "impl AppState { fn with_repo(_: netroll_adapters::pg::accounts::AccountRepo) {} }",
        ),
        (
            "state.rs",
            "impl Other { fn new(_: netroll_adapters::pg::accounts::AccountRepo) {} }",
        ),
        (
            "state.rs",
            "mod inner { impl AppState { fn new(_: netroll_adapters::pg::accounts::AccountRepo) {} } }",
        ),
        (
            "finalizer.rs",
            "impl AppState { fn new() { use netroll_adapters::pg::accounts::AccountRepo; } }",
        ),
    ] {
        let tree = if file == "state.rs" {
            clean_tree_replacing(file, &format!("{STATE}{source}"))
        } else {
            clean_tree_with(file, source)
        };
        let breaches = repository_breaches(&tree);
        assert_eq!(breaches.len(), 1, "{source}: {breaches:?}");
    }
}

#[test]
fn a_site_is_still_found_when_its_signature_or_its_neighbours_grow() {
    for state in [
        format!("struct Hooks {{ on_close: fn(u64) -> u64 }}{STATE}"),
        STATE.replace("new(pool", "new(key: [u8; 32], pool"),
        STATE.replace(
            "-> Self {\n        use",
            "-> Self where [u8; 4]: Sized {\n        use",
        ),
        STATE.replace("impl AppState", "impl<C: Clock> AppState<C>"),
    ] {
        let tree = clean_tree_replacing("state.rs", &state);
        assert_eq!(sqlx_breaches(&tree), Vec::<String>::new(), "{state}");
        assert_eq!(repository_breaches(&tree), Vec::<String>::new(), "{state}");
    }
}

#[test]
fn every_way_to_name_a_repository_outside_the_state_is_a_breach() {
    for source in [
        "use netroll_adapters::pg::accounts::AccountRepo;",
        "use netroll_adapters::{crypto::EnvelopeCipher, pg::accounts::AccountRepo};",
        "use netroll_adapters::pg;",
        "use netroll_adapters::*; use pg::accounts::AccountRepo;",
        "use netroll_adapters as a; use a::pg::accounts::AccountRepo;",
        "use netroll_adapters::pg::session_events::SessionEventLog;",
        "use netroll_adapters::pg::session_events::{to_payload};",
        "fn f(_: &netroll_adapters::pg::accounts::AccountRepo) {}",
    ] {
        let breaches = repository_breaches(&clean_tree_with("finalizer.rs", source));
        assert_eq!(breaches.len(), 1, "{source}: {breaches:?}");
        assert!(breaches[0].starts_with("finalizer.rs"), "{breaches:?}");
    }
}

#[test]
fn an_entry_that_is_no_longer_needed_is_a_breach() {
    for (file, _) in SQLX_SITES {
        let breaches = sqlx_breaches(&clean_tree_replacing(file, ""));
        assert!(
            breaches.iter().any(|b| b.contains(file)),
            "{file}: {breaches:?}"
        );
    }
    for (file, names) in WIRE_HELPERS {
        let breaches = repository_breaches(&clean_tree_replacing(file, ""));
        assert_eq!(breaches.len(), names.len(), "{file}: {breaches:?}");
    }
    let no_state = clean_tree_replacing("state.rs", "");
    assert_eq!(repository_breaches(&no_state).len(), 1);
}
