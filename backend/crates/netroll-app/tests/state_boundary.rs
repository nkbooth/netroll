// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! A handler receives the parts of the state it uses, never the whole. `AppState`
//! is named only where the server is put together, so a signature says what its
//! handler can reach.

mod support;

use std::collections::BTreeSet;

use support::source_scan::{
    at_line, code_only, enclosing_function, matching_close, mentions, next_word_is, previous_word,
    source_files, starts, statement_start,
};

const STATE: &str = "AppState";
const STATE_FILE: &str = "state.rs";
const ENTRY_POINT: &str = "main.rs";
const ROUTER_FILE: &str = "http/mod.rs";
const ROUTERS: [&str; 3] = ["api_router", "api_router_ip_limited", "compose_router"];

// `AppState`'s own fields, as (field, sub-state).
const GROUPS: [(&str, &str); 7] = [
    ("identity", "IdentityState"),
    ("nets", "NetsState"),
    ("live", "LiveState"),
    ("lookup", "LookupState"),
    ("delivery", "DeliveryState"),
    ("moderation", "ModerationState"),
    ("runtime", "RuntimeState"),
];

// What may be built from the whole state. A struct of every group built from
// `AppState` would be the whole state under another name. One that takes each
// group with its own `FromRef` bound names no `AppState` and is not seen here.
const SERVICES: [&str; 8] = [
    "AddCheckIn",
    "EditCheckIn",
    "OwnerSocket",
    "DeliveryService",
    "LookupService",
    "PostCommit",
    "SessionReader",
    "Enricher",
];

// A private import that keeps the name. An alias or a re-export would let a
// handler take the state under a name this scan does not look for.
fn is_plain_import(chars: &[char], at: usize) -> bool {
    next_word_is(chars, statement_start(chars, at), "use")
        && !next_word_is(chars, at + STATE.len(), "as")
}

fn follows(chars: &[char], at: usize, lead: &str) -> bool {
    at.checked_sub(lead.chars().count())
        .is_some_and(|start| starts(chars, start, lead))
}

fn is_router_parameter(chars: &[char], at: usize) -> bool {
    follows(chars, at, "Router<") && chars.get(at + STATE.len()) == Some(&'>')
}

// What the state's own file may do with it: declare it, implement it and read a
// part out of it. An alias or a wrapper would be a second way to take it whole.
fn is_the_states_own(chars: &[char], at: usize) -> bool {
    ["struct ", "impl ", "&"]
        .iter()
        .any(|lead| follows(chars, at, lead))
        || follows(chars, at, "FromRef<") && is_from_ref_for_a_known_part(chars, at)
}

fn is_from_ref_for_a_known_part(chars: &[char], at: usize) -> bool {
    let rest: String = chars[at + STATE.len()..].iter().collect();
    rest.strip_prefix("> for ")
        .and_then(|rest| rest.split_once(" {"))
        .is_some_and(|(target, _)| {
            SERVICES.contains(&target) || GROUPS.iter().any(|(_, group)| *group == target)
        })
}

// Where something else takes the name `Router`, under which `Router<AppState>`
// could be the extractor that hands over the whole state.
fn router_impostors(chars: &[char]) -> Vec<usize> {
    mentions(chars, "Router")
        .into_iter()
        .filter(|&at| {
            ["as", "struct", "enum", "union", "type"].contains(&previous_word(chars, at).as_str())
        })
        .collect()
}

// Every mention of `AppState` that is not one of its sites, and every site with
// no mention left.
fn state_breaches(files: &[(String, String)]) -> Vec<String> {
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut breaches = Vec::new();
    for (file, source) in files {
        let chars: Vec<char> = code_only(source).chars().collect();
        for at in mentions(&chars, STATE) {
            if file == STATE_FILE && is_the_states_own(&chars, at) {
                used.insert(STATE_FILE);
            } else if file == ENTRY_POINT {
                used.insert(ENTRY_POINT);
            } else if file != STATE_FILE
                && (is_plain_import(&chars, at) || is_router_parameter(&chars, at))
            {
                continue;
            } else if let Some(router) = router_around(file, &chars, at) {
                used.insert(router);
            } else {
                breaches.push(format!("{} takes AppState", at_line(file, &chars, at)));
            }
        }
        for at in router_impostors(&chars) {
            breaches.push(format!("{} renames Router", at_line(file, &chars, at)));
        }
    }
    let unused = [STATE_FILE, ENTRY_POINT]
        .into_iter()
        .chain(ROUTERS)
        .filter(|site| !used.contains(site))
        .map(|site| format!("{site} no longer names AppState: drop its entry"));
    breaches.extend(unused);
    breaches
}

// A router takes the state as its own parameter; a handler written inside one
// would take it out of an extractor.
fn router_around(file: &str, chars: &[char], at: usize) -> Option<&'static str> {
    if !follows(chars, at, "state: ") {
        return None;
    }
    let function = enclosing_function(chars, at)?;
    ROUTERS
        .into_iter()
        .find(|router| file == ROUTER_FILE && function == *router)
}

// The fields of the struct called `name`, as (field, type).
fn fields(chars: &[char], name: &str) -> Vec<(String, String)> {
    let heading = format!("struct {name} {{");
    let start = (0..chars.len())
        .find(|&i| starts(chars, i, &heading))
        .unwrap_or_else(|| panic!("{STATE_FILE} declares no `{heading}`"));
    let open = start + heading.chars().count() - 1;
    let close = matching_close(chars, open, '{', '}').expect("the struct closes");
    let body: String = chars[open + 1..close].iter().collect();
    let mut depth = 0i32;
    // The arrow of a function type closes no bracket.
    let body = body.replace("->", "");
    body.split(|c| {
        depth += i32::from(matches!(c, '<' | '(' | '[')) - i32::from(matches!(c, '>' | ')' | ']'));
        c == ',' && depth == 0
    })
    .filter_map(|field| field.split_once(':'))
    .map(|(field, kind)| {
        let field = field.split_whitespace().last().expect("a field has a name");
        (field.to_owned(), kind.trim().to_owned())
    })
    .collect()
}

// What is wrong with how `state.rs` groups its fields.
fn grouping_breaches(source: &str) -> Vec<String> {
    let chars: Vec<char> = code_only(source).chars().collect();
    let declared = fields(&chars, STATE);
    let expected = GROUPS.map(|(field, kind)| (field.to_owned(), kind.to_owned()));
    let mut breaches = Vec::new();
    if declared != expected {
        breaches.push(format!("AppState's fields are {declared:?}"));
    }
    let mut seen = BTreeSet::new();
    for (_, group) in GROUPS {
        for (field, kind) in fields(&chars, group) {
            let kind: Vec<char> = kind.chars().collect();
            if GROUPS
                .iter()
                .any(|(_, other)| !mentions(&kind, other).is_empty())
            {
                breaches.push(format!("{group} holds another group in {field}"));
            }
            if !seen.insert(field.clone()) {
                breaches.push(format!("{field} is in a second group, {group}"));
            }
        }
    }
    breaches
}

#[test]
fn only_the_composition_root_and_the_routers_name_the_whole_state() {
    let breaches = state_breaches(&source_files());
    assert!(
        breaches.is_empty(),
        "take the sub-state or the service the code uses instead:\n{}",
        breaches.join("\n")
    );
}

#[test]
fn the_state_is_seven_groups_and_every_field_is_in_one() {
    let files = source_files();
    let (_, state) = files
        .iter()
        .find(|(file, _)| file == STATE_FILE)
        .expect("the state module exists");
    assert_eq!(grouping_breaches(state), Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// The scans themselves, on a small tree that meets both rules
// ---------------------------------------------------------------------------

fn state_file() -> String {
    let groups: String = GROUPS
        .iter()
        .map(|(field, kind)| {
            format!("pub struct {kind} {{ pub {field}_limits: Arc<Map<u8, u8>>, pub {field}_clock: u8 }}\n")
        })
        .collect();
    let state: String = GROUPS
        .iter()
        .map(|(field, kind)| format!("    pub {field}: {kind},\n"))
        .collect();
    format!(
        "{groups}pub struct AppState {{\n{state}}}
impl AppState {{ pub fn new() -> Self {{ todo!() }} }}
impl FromRef<AppState> for LiveState {{
    fn from_ref(state: &AppState) -> Self {{ state.live.clone() }}
}}
"
    )
}

const ROUTER: &str = "
use crate::state::{AppState, LiveState};
pub fn api_router(state: AppState) -> Router { compose_router(routes(), state) }
pub fn api_router_ip_limited(state: AppState) -> Router { compose_router(routes(), state) }
fn routes() -> Router<AppState> { Router::new() }
fn compose_router(routes: Router<AppState>, state: AppState) -> Router { todo!() }
";

fn clean_tree() -> Vec<(String, String)> {
    [
        ("state.rs", state_file()),
        ("main.rs", "fn main() { AppState::new(); }".to_owned()),
        ("http/mod.rs", ROUTER.to_owned()),
        (
            "http/health.rs",
            "use crate::state::AppState;\npub fn routes() -> Router<AppState> { todo!() }"
                .to_owned(),
        ),
    ]
    .map(|(file, source)| (file.to_owned(), source))
    .to_vec()
}

fn clean_tree_with(file: &str, extra: &str) -> Vec<(String, String)> {
    let mut tree = clean_tree();
    match tree.iter_mut().find(|(path, _)| path == file) {
        Some((_, source)) => source.push_str(extra),
        None => tree.push((file.to_owned(), extra.to_owned())),
    }
    tree
}

#[test]
fn a_tree_that_meets_both_rules_has_no_breach() {
    assert_eq!(state_breaches(&clean_tree()), Vec::<String>::new());
    assert_eq!(grouping_breaches(&state_file()), Vec::<String>::new());
}

#[test]
fn prose_or_a_longer_name_is_not_a_breach() {
    let tree = clean_tree_with(
        "ws/hub.rs",
        "/// Held in `AppState`.
         fn f(_: &MyAppState, _: AppStateless) { /* AppState */ let _ = \"AppState\"; }",
    );
    assert_eq!(state_breaches(&tree), Vec::<String>::new());
}

#[test]
fn every_way_to_take_the_whole_state_outside_its_sites_is_a_breach() {
    let mut wrong = Vec::new();
    for source in [
        "async fn healthz(State(state): State<AppState>) {}",
        "async fn healthz(state: State<crate::state::AppState>) {}",
        "async fn account_body(state: &AppState) {}",
        "impl FromRequestParts<AppState> for AdminAccount {}",
        "impl FromRef<AppState> for Everything {}",
        "use crate::state::AppState as S;",
        "use crate::state::{AppState as S, LiveState};",
        "use crate::state::{LiveState, AppState as S};",
        "use crate::state::AppState                                             as S;",
        "mod m { use axum::extract::State as Router; }",
        "struct Router<S>(S);",
        "type Router<S> = State<S>;",
        "enum Router<S> { Whole(S) }",
        "union Router<S: Copy> { whole: S }",
        "use axum::extract::State as/**/Router;",
        "use axum::extract::State as  Router;",
        "use axum::extract::State as\n    Router;",
        "use axum::extract::State as /* the state */ Router;",
        "use crate::state::AppState as/**/Whole;",
        "fn f(state: &mut/**/AppState) {}",
        "pub use crate::state::AppState;",
        "pub(crate) use crate::state::{AppState, LiveState};",
        "type Whole = AppState;",
        "struct Held { state: AppState }",
        "fn f() { let _ = AppState::new(); }",
        "fn api_router(state: AppState) {}",
        "#[cfg(test)]\nmod tests { fn f(_: AppState) {} }",
    ] {
        let breaches = state_breaches(&clean_tree_with("ws/mod.rs", source));
        if breaches.len() != 1 || !breaches[0].starts_with("ws/mod.rs:") {
            wrong.push(format!("{source}: {breaches:?}"));
        }
    }
    assert!(wrong.is_empty(), "not one breach:\n{}", wrong.join("\n"));
}

#[test]
fn a_router_covers_itself_and_no_other_code_in_its_file() {
    for source in [
        "async fn healthz(State(state): State<AppState>) {}",
        "mod inner { fn api_router(state: AppState) {} }",
        "impl Other { fn api_router(state: AppState) {} }",
        "trait T { fn compose_router(state: AppState) {} }",
        "fn api_router() { async fn whole(State(state): State<AppState>) {} }",
    ] {
        let breaches = state_breaches(&clean_tree_with("http/mod.rs", source));
        assert_eq!(breaches.len(), 1, "{source}: {breaches:?}");
    }
}

#[test]
fn the_state_file_may_not_offer_the_state_whole_under_another_name() {
    for source in [
        "pub type Whole = AppState;",
        "type Whole = AppState;",
        "pub(crate) type Whole = Arc<AppState>;",
        "pub use self::AppState as Whole;",
        "pub struct Whole(AppState);",
        "pub struct Whole { state: Arc<AppState> }",
        "impl FromRef<AppState> for Everything { }",
        "impl FromRef<AppState> for crate::ws::publisher::CommitPublisher { }",
    ] {
        let breaches = state_breaches(&clean_tree_with("state.rs", source));
        assert_eq!(breaches.len(), 1, "{source}: {breaches:?}");
    }
}

#[test]
fn a_site_that_no_longer_names_the_state_is_a_breach() {
    for file in [STATE_FILE, ENTRY_POINT] {
        let mut tree = clean_tree();
        tree.retain(|(path, _)| path != file);
        assert_eq!(state_breaches(&tree).len(), 1, "{file}");
    }
    let mut tree = clean_tree();
    tree.retain(|(path, _)| path != ROUTER_FILE);
    assert_eq!(state_breaches(&tree).len(), ROUTERS.len());
    assert_eq!(state_breaches(&[]).len(), 2 + ROUTERS.len());
}

#[test]
fn a_field_outside_its_one_group_is_a_breach() {
    let clean = state_file();
    for (what, source) in [
        (
            "an eighth field",
            clean.replace(
                "pub live: LiveState,",
                "pub live: LiveState,\n    pub hub: Hub,",
            ),
        ),
        (
            "a missing group",
            clean.replace("    pub live: LiveState,\n", ""),
        ),
        (
            "a group held under another type",
            clean.replace("pub live: LiveState,", "pub live: NetsState,"),
        ),
        (
            "a field in two groups",
            clean.replace("pub live_clock: u8", "pub nets_clock: u8"),
        ),
        (
            "a repeated field after a generic type",
            clean.replace("pub live_limits:", "pub nets_limits:"),
        ),
        (
            "a repeated field after a function type",
            clean.replace(
                "pub live_limits: Arc<Map<u8, u8>>, pub live_clock",
                "pub live_limits: Arc<dyn Fn() -> u8>, pub nets_clock",
            ),
        ),
        (
            "a group inside another",
            clean.replace("pub live_clock: u8", "pub live_clock: Arc<NetsState>"),
        ),
    ] {
        assert_ne!(source, clean, "{what} changed nothing");
        assert_eq!(grouping_breaches(&source).len(), 1, "{what}");
    }
}
