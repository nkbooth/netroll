// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! A use case knows nothing of HTTP, SQL, the application state or a client's
//! connection. What it may name is a list, so whatever nobody thought of is refused.

mod support;

use std::collections::BTreeSet;
use std::path::Path;

use support::source_scan::{at_line, code_only, matching_close, source_files};

const USE_CASES: &str = "use_cases/";

// The modules of this crate a use case may name.
const MODULES: [&str; 8] = [
    "enrichment",
    "post_commit",
    "rate_limit",
    "undefinable",
    "use_cases",
    "ws::hub",
    "ws::locks",
    "ws::presence",
];

// The crates it may name. Every other one in `Cargo.toml` is refused.
const CRATES: [&str; 5] = ["netroll_domain", "serde", "thiserror", "tracing", "uuid"];

// The crates its tests may name as well.
const TEST_CRATES: [&str; 1] = ["tokio"];

// What of the standard library reaches outside the process.
const STD_OUTSIDE: [&str; 5] = ["env", "fs", "net", "os", "process"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    text: String,
    at: usize,
}

// Words, `::`, and every other visible character alone.
fn tokens(chars: &[char]) -> Vec<Token> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let len = if is_word(chars[i]) {
            chars[i..].iter().take_while(|c| is_word(**c)).count()
        } else if chars[i..].starts_with(&[':', ':']) {
            2
        } else {
            1
        };
        if !chars[i].is_whitespace() {
            out.push(Token {
                text: chars[i..i + len].iter().collect(),
                at: i,
            });
        }
        i += len;
    }
    out
}

fn text(tokens: &[Token], i: usize) -> &str {
    tokens.get(i).map_or("", |token| token.text.as_str())
}

fn before(tokens: &[Token], i: usize) -> &str {
    i.checked_sub(1).map_or("", |i| text(tokens, i))
}

// Every path that starts at token `i`, with an import's lists spelled out.
fn paths(tokens: &[Token], i: usize) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    spell_out(tokens, i, &[], &mut out);
    out
}

// Returns the token after the path or the list.
fn spell_out(tokens: &[Token], i: usize, lead: &[String], out: &mut Vec<Vec<String>>) -> usize {
    if text(tokens, i) == "{" {
        let mut at = i + 1;
        while !["}", ""].contains(&text(tokens, at)) {
            at = spell_out(tokens, at, lead, out);
            // Past an alias and the comma.
            while ![",", "}", ""].contains(&text(tokens, at)) {
                at += 1;
            }
            at += usize::from(text(tokens, at) == ",");
        }
        return at + 1;
    }
    let mut path = lead.to_vec();
    path.push(text(tokens, i).to_owned());
    let continues = text(tokens, i + 1) == "::" && !["<", ""].contains(&text(tokens, i + 2));
    if continues {
        spell_out(tokens, i + 2, &path, out)
    } else {
        out.push(path);
        i + 1
    }
}

// `::axum` starts one too: only a word or a closed generic before the colons
// makes this a later part of a path.
fn starts_a_path(tokens: &[Token], i: usize) -> bool {
    before(tokens, i) != "::"
        || !before(tokens, i - 1).ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '>')
}

fn is_visibility(tokens: &[Token], i: usize) -> bool {
    before(tokens, i) == "(" && text(tokens, i + 1) == ")" && i > 1 && text(tokens, i - 2) == "pub"
}

// The allowed module `path` leads into. Its first word is `crate`.
fn module_of(path: &[String]) -> Option<&'static str> {
    MODULES.into_iter().find(|module| {
        let words: Vec<&str> = module.split("::").collect();
        path.len() > words.len() && path[1..].iter().zip(&words).all(|(a, b)| a == b)
    })
}

// The spans of the inline modules, as (is a test module, open brace, close brace).
fn inline_modules(chars: &[char], tokens: &[Token]) -> Vec<(bool, usize, usize)> {
    (0..tokens.len())
        .filter(|&i| text(tokens, i) == "mod" && text(tokens, i + 2) == "{")
        .map(|i| {
            let lead: String = tokens[i.saturating_sub(7)..i]
                .iter()
                .map(|token| token.text.as_str())
                .collect();
            let open = tokens[i + 2].at;
            let close = matching_close(chars, open, '{', '}').unwrap_or(chars.len());
            (lead.ends_with("#[cfg(test)]"), open, close)
        })
        .collect()
}

// How many modules `at` is below `use_cases`.
fn depth(file: &str, modules: &[(bool, usize, usize)], at: usize) -> usize {
    let below = file.strip_prefix(USE_CASES).unwrap_or(file);
    let own = below.split('/').count() - usize::from(below.ends_with("mod.rs"));
    own + modules
        .iter()
        .filter(|(_, open, close)| (*open..*close).contains(&at))
        .count()
}

// The use-case files `use_cases/mod.rs` compiles for tests only.
fn test_files(files: &[(String, String)]) -> Vec<String> {
    let Some((_, root)) = files.iter().find(|(file, _)| file == "use_cases/mod.rs") else {
        return Vec::new();
    };
    let compact: String = code_only(root)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    compact
        .split("#[cfg(test)]mod")
        .skip(1)
        .filter_map(|rest| rest.split_once(';'))
        .map(|(name, _)| format!("{USE_CASES}{name}.rs"))
        .collect()
}

// Every struct of `state.rs` whose name ends in `State`: the whole and its parts.
fn state_names(files: &[(String, String)]) -> BTreeSet<String> {
    let source = files
        .iter()
        .find(|(file, _)| file == "state.rs")
        .map_or("", |(_, source)| source);
    let chars: Vec<char> = code_only(source).chars().collect();
    tokens(&chars)
        .windows(2)
        .filter(|pair| pair[0].text == "struct" && pair[1].text.ends_with("State"))
        .map(|pair| pair[1].text.clone())
        .collect()
}

// The crates a manifest depends on, by the name the code uses.
fn dependencies(manifest: &str) -> BTreeSet<String> {
    let mut in_section = false;
    let mut names = BTreeSet::new();
    for line in manifest.lines() {
        let line: String = line
            .split('#')
            .next()
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let name = if let Some(header) = line.strip_prefix('[') {
            in_section = header.ends_with("dependencies]");
            header
                .split_once("dependencies.")
                .map(|(_, name)| name.trim_end_matches(']'))
        } else {
            let dotted = line.strip_prefix("dependencies.");
            dotted
                .or(in_section.then_some(line.as_str()))
                .and_then(|entry| entry.split(['=', '.']).next())
        };
        names.extend(name.map(|name| name.trim_matches(['"', '\'']).replace('-', "_")));
    }
    names.remove("");
    names
}

// The macros the files outside `use_cases` define. One in textual scope needs
// no path.
fn macros_from_outside(files: &[(String, String)]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (_, source) in files
        .iter()
        .filter(|(file, _)| !file.starts_with(USE_CASES))
    {
        let chars: Vec<char> = code_only(source).chars().collect();
        let tokens = tokens(&chars);
        names.extend(
            (0..tokens.len())
                .filter(|&i| text(&tokens, i) == "macro_rules" && text(&tokens, i + 1) == "!")
                .map(|i| text(&tokens, i + 2).to_owned()),
        );
    }
    names
}

struct Scan<'a> {
    crates: BTreeSet<String>,
    states: BTreeSet<String>,
    macros: BTreeSet<String>,
    used: BTreeSet<&'a str>,
    breaches: Vec<String>,
}

impl Scan<'_> {
    fn breach(&mut self, file: &str, chars: &[char], at: usize, what: &str) {
        self.breaches
            .push(format!("{} {what}", at_line(file, chars, at)));
    }

    fn use_case(&mut self, file: &str, source: &str, is_test_file: bool) {
        let chars: Vec<char> = code_only(source).chars().collect();
        let tokens = tokens(&chars);
        let modules = inline_modules(&chars, &tokens);
        for (i, token) in tokens.iter().enumerate() {
            let at = token.at;
            let next = text(&tokens, i + 1);
            let in_tests = is_test_file
                || modules
                    .iter()
                    .any(|(is_test, open, close)| *is_test && (*open..*close).contains(&at));
            let word = token.text.as_str();
            match word {
                "crate" if is_visibility(&tokens, i) || before(&tokens, i) == "extern" => {}
                "crate" => {
                    for path in paths(&tokens, i) {
                        let module = module_of(&path);
                        self.used.extend(module);
                        if module.is_none() || path.last().is_some_and(|last| last == "*") {
                            self.breach(file, &chars, at, &format!("names {}", path.join("::")));
                        }
                    }
                }
                "super" if starts_a_path(&tokens, i) || before(&tokens, i - 1) == "self" => {
                    let allowed = depth(file, &modules, at);
                    if paths(&tokens, i)
                        .iter()
                        .any(|path| path.iter().filter(|word| *word == "super").count() > allowed)
                    {
                        self.breach(file, &chars, at, "climbs out of use_cases");
                    }
                }
                "std" if starts_a_path(&tokens, i) => {
                    for path in paths(&tokens, i) {
                        let outside = path.get(1).is_none_or(|module| {
                            module == "*" || STD_OUTSIDE.contains(&module.as_str())
                        });
                        if outside {
                            self.breach(file, &chars, at, &format!("names {}", path.join("::")));
                        }
                    }
                }
                _ if next == "!" && self.macros.contains(word) => {
                    self.breach(file, &chars, at, &format!("expands {word}!"));
                }
                "path" if next == "=" && ["[", ","].contains(&before(&tokens, i)) => {
                    self.breach(file, &chars, at, "redirects a module")
                }
                "include" if next == "!" => self.breach(file, &chars, at, "includes a file"),
                "ApiError" => self.breach(file, &chars, at, "names ApiError"),
                _ if self.states.contains(word) => {
                    self.breach(file, &chars, at, &format!("names {word}"));
                }
                _ if starts_a_path(&tokens, i) && self.crates.contains(word) => {
                    let allowed = CRATES
                        .into_iter()
                        .chain(TEST_CRATES.into_iter().filter(|_| in_tests))
                        .find(|name| *name == word);
                    self.used.extend(allowed);
                    if allowed.is_none() {
                        self.breach(file, &chars, at, &format!("names {word}"));
                    }
                }
                _ => {}
            }
        }
    }

    // `extern crate self as app` would open every module under another name.
    fn no_extern_crate(&mut self, file: &str, source: &str) {
        let chars: Vec<char> = code_only(source).chars().collect();
        let tokens = tokens(&chars);
        for pair in tokens.windows(2) {
            if pair[0].text == "extern" && pair[1].text == "crate" {
                self.breach(file, &chars, pair[0].at, "declares an extern crate");
            }
        }
    }

    // An allowed module could hand a use case what it may not name: under a name
    // of its own, in a public field, or as an answer. Not seen, of what is known: what a
    // trait's method answers in its `impl`, what a callback is handed, an `impl` for
    // an allowed type in another file, and a glob from a module imported by name.
    fn allowed_module(&mut self, file: &str, source: &str) {
        let chars: Vec<char> = code_only(source).chars().collect();
        let tokens = tokens(&chars);
        let outside = self.names_from_outside(file, &tokens);
        for at in self.globs_from_outside(file, &chars, &tokens) {
            self.breach(file, &chars, at, "imports all of an outside module");
        }
        for i in 0..tokens.len() {
            let what = match text(&tokens, i) {
                "path"
                    if text(&tokens, i + 1) == "=" && ["[", ","].contains(&before(&tokens, i)) =>
                {
                    self.breach(file, &chars, tokens[i].at, "redirects a module");
                    continue;
                }
                "include" if text(&tokens, i + 1) == "!" => {
                    self.breach(file, &chars, tokens[i].at, "includes a file");
                    continue;
                }
                "use" if is_public(&tokens, i) => {
                    self.breach(file, &chars, tokens[i].at, "re-exports a name");
                    continue;
                }
                "type" => i..end_of(&tokens, i, &[";"]),
                "pub" => handed_over(&tokens, i),
                _ => continue,
            };
            if tokens[what].iter().any(|word| outside.contains(&word.text)) {
                self.breach(file, &chars, tokens[i].at, "hands over an outside type");
            }
        }
    }

    fn is_a_refused_crate(&self, word: &str) -> bool {
        self.crates.contains(word) && !CRATES.contains(&word) && !TEST_CRATES.contains(&word)
    }

    // What a file names of a module or a crate a use case may not name, by the
    // last word of each path.
    fn names_from_outside(&self, file: &str, tokens: &[Token]) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for (i, token) in tokens.iter().enumerate() {
            let word = token.text.as_str();
            let from_refused = starts_a_path(tokens, i) && self.is_a_refused_crate(word);
            let in_crate = match word {
                "crate" => !is_visibility(tokens, i),
                "super" => starts_a_path(tokens, i),
                _ => false,
            };
            if !from_refused && !in_crate {
                continue;
            }
            names.extend(
                paths(tokens, i)
                    .into_iter()
                    .filter(|path| from_refused || module_of(&from_the_root(file, path)).is_none())
                    .filter_map(|path| path.last().cloned())
                    .filter(|name| name != "*"),
            );
        }
        let aliases: Vec<String> = (0..tokens.len())
            .filter(|&i| text(tokens, i) == "use")
            .flat_map(|i| i..end_of(tokens, i, &[";"]))
            .filter(|&i| text(tokens, i) == "as" && names.contains(before(tokens, i)))
            .map(|i| text(tokens, i + 1).to_owned())
            .collect();
        names.extend(aliases);
        names
    }

    // Where a file imports everything a module or a crate a use case may not name
    // holds: the names it brings are nowhere to be read.
    fn globs_from_outside(&self, file: &str, chars: &[char], tokens: &[Token]) -> Vec<usize> {
        let modules = inline_modules(chars, tokens);
        let mut globs = Vec::new();
        for (i, token) in tokens.iter().enumerate() {
            let word = token.text.as_str();
            let from_refused = starts_a_path(tokens, i) && self.is_a_refused_crate(word);
            let in_crate = match word {
                "crate" => !is_visibility(tokens, i),
                "super" => starts_a_path(tokens, i),
                _ => false,
            };
            if !from_refused && !in_crate {
                continue;
            }
            // An inline module's first `super`s stay in the file.
            let inline = modules
                .iter()
                .filter(|(_, open, close)| (*open..*close).contains(&token.at))
                .count();
            let is_outside = |path: &Vec<String>| {
                let climbs = path.iter().take_while(|word| *word == "super").count();
                let stays = climbs > 0 && climbs <= inline;
                let from_file = if climbs > inline {
                    &path[inline..]
                } else {
                    path
                };
                !stays && (from_refused || module_of(&from_the_root(file, from_file)).is_none())
            };
            if paths(tokens, i)
                .iter()
                .any(|path| path.last().is_some_and(|last| last == "*") && is_outside(path))
            {
                globs.push(token.at);
            }
        }
        globs
    }
}

// `path` with a leading `super` chain resolved against the module `file` is.
fn from_the_root(file: &str, path: &[String]) -> Vec<String> {
    let climbs = path.iter().take_while(|word| *word == "super").count();
    if climbs == 0 {
        return path.to_vec();
    }
    let own: Vec<&str> = file.trim_end_matches(".rs").split('/').collect();
    let kept = own.len().saturating_sub(climbs);
    std::iter::once("crate")
        .chain(own[..kept].iter().copied())
        .map(str::to_owned)
        .chain(path[climbs..].iter().cloned())
        .collect()
}

// The first token at or after `i` that is one of `ends` outside every bracket,
// or that closes a bracket opened before `i`.
fn end_of(tokens: &[Token], i: usize, ends: &[&str]) -> usize {
    let mut depth = 0usize;
    for at in i..tokens.len() {
        let word = text(tokens, at);
        if depth == 0 && ends.contains(&word) {
            return at;
        }
        let is_arrow = word == ">" && before(tokens, at) == "-";
        match word {
            "(" | "[" | "{" | "<" => depth += 1,
            ")" | "]" | "}" | ">" if !is_arrow => match depth.checked_sub(1) {
                Some(less) => depth = less,
                None => return at,
            },
            _ => {}
        }
    }
    tokens.len()
}

// What the `pub` at `i` lets a caller take: a field's type, a function's answer,
// or all an enum or a trait declares.
fn handed_over(tokens: &[Token], i: usize) -> std::ops::Range<usize> {
    let item = if text(tokens, i + 1) == "(" {
        end_of(tokens, i + 2, &[")"]) + 1
    } else {
        i + 1
    };
    let keyword = (item..item + 3).find(|&at| text(tokens, at) == "fn");
    if let Some(function) = keyword {
        let parameters = end_of(tokens, function, &["("]);
        let answer = end_of(tokens, parameters + 1, &[")"]);
        return answer..end_of(tokens, answer + 1, &["{", ";"]);
    }
    match text(tokens, item) {
        "enum" | "trait" => {
            let body = end_of(tokens, item, &["{", ";"]);
            item..end_of(tokens, body + 1, &["}"])
        }
        "struct" | "mod" | "use" | "type" => item..item,
        _ => item..end_of(tokens, item, &[",", ";"]),
    }
}

// Whether the keyword at `i` follows `pub` or `pub(…)`.
fn is_public(tokens: &[Token], i: usize) -> bool {
    let end = if before(tokens, i) == ")" {
        (0..i).rev().find(|&at| text(tokens, at) == "(")
    } else {
        Some(i)
    };
    end.is_some_and(|end| before(tokens, end) == "pub")
}

fn breaches(files: &[(String, String)], manifest: &str) -> Vec<String> {
    let mut scan = Scan {
        crates: dependencies(manifest),
        states: state_names(files),
        macros: macros_from_outside(files),
        used: BTreeSet::new(),
        breaches: Vec::new(),
    };
    if scan.states.is_empty() {
        scan.breaches.push("state.rs declares no state".to_owned());
    }
    let tests_only = test_files(files);
    let use_cases = files.iter().filter(|(file, _)| file.starts_with(USE_CASES));
    for (file, source) in use_cases {
        scan.use_case(file, source, tests_only.contains(file));
    }
    for module in MODULES.into_iter().filter(|module| *module != "use_cases") {
        let own = module.replace("::", "/");
        let file = format!("{own}.rs");
        if !files.iter().any(|(path, _)| *path == file) {
            scan.breaches.push(format!("{file} is gone"));
        }
        let below = format!("{own}/");
        for (path, source) in files {
            if *path == file || path.starts_with(&below) {
                scan.allowed_module(path, source);
            }
        }
    }
    for (file, source) in files {
        scan.no_extern_crate(file, source);
    }
    let unused = MODULES
        .into_iter()
        .chain(CRATES)
        .chain(TEST_CRATES)
        .filter(|name| !scan.used.contains(name))
        .map(|name| format!("no use case names {name}: drop its entry"));
    scan.breaches.extend(unused);
    scan.breaches
}

fn manifest() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    std::fs::read_to_string(path).expect("the crate's manifest")
}

#[test]
fn a_use_case_names_nothing_but_the_domain_and_the_parts_it_is_built_from() {
    let breaches = breaches(&source_files(), &manifest());
    assert!(
        breaches.is_empty(),
        "a use case reports typed errors and leaves HTTP, SQL and the connection to its caller:\n{}",
        breaches.join("\n")
    );
}

// ---------------------------------------------------------------------------
// The scan itself, on a small tree that meets the rule
// ---------------------------------------------------------------------------

const MANIFEST: &str = "[package]\nname = \"netroll-app\"\n
[dependencies]
netroll-domain = { path = \"../netroll-domain\" }
netroll-adapters = { path = \"../netroll-adapters\" }
# axum-test = \"1\"
axum = { workspace = true }
serde = { workspace = true }
sqlx.workspace = true
thiserror = \"2\"
tokio = { workspace = true }
tracing = { workspace = true }
uuid = { workspace = true }

[dev-dependencies]
tower = \"0.5\"

[lints]
workspace = true
";

const USE_CASE: &str = "
use netroll_domain::ports::live::{NetSessionRow, NetSessionStore};
use serde::Deserialize;
use uuid::Uuid;
use super::other::Helper;
use crate::enrichment::{Enricher, EnrichmentRequest};
use crate::rate_limit::SelfCheckInRateLimiter as Limiter;
use crate::{post_commit::PostCommit, undefinable::Undefinable, ws::{hub::SessionHub, locks, presence}};
/// Not `axum`, nor `crate::http::problem::ApiError`, nor `LiveState`.
#[derive(thiserror::Error)]
pub(crate) enum E { #[error(\"axum::Json and ApiError\")] Gone }
pub(crate) fn act(hub: &crate::ws::hub::SessionHub) { /* sqlx */ tracing::info!(\"acted\"); }
fn turbofish() { crate::use_cases::other::help::<u8>(); let path = 1; }
#[cfg(test)]
mod tests {
    use super::super::other::Helper;
    use super::*;
    #[tokio::test]
    async fn acts() { tokio::task::yield_now().await; }
}
";

fn clean_tree() -> Vec<(String, String)> {
    [
        (
            "state.rs",
            "pub struct AppState { pub live: LiveState }\npub struct LiveState;",
        ),
        ("enrichment.rs", "pub type Sink = Arc<Vec<Report>>;"),
        (
            "post_commit.rs",
            "use crate::shutdown::Shutdown;\npub(crate) struct PostCommit { shutdown: Shutdown }",
        ),
        ("rate_limit.rs", "pub struct SelfCheckInRateLimiter;"),
        ("undefinable.rs", "pub enum Undefinable<T> { Value(T) }"),
        (
            "ws/hub.rs",
            "use tokio::sync::broadcast;\ntype Channel = broadcast::Sender<u8>;\npub struct SessionHub;",
        ),
        ("ws/locks.rs", "pub struct SessionLocks;"),
        ("ws/presence.rs", "pub struct SessionPresence;"),
        (
            "use_cases/mod.rs",
            "mod act;\nmod other;\n#[cfg(test)]\nmod fakes;",
        ),
        ("use_cases/act.rs", USE_CASE),
        ("use_cases/other.rs", "pub(super) struct Helper;"),
        ("use_cases/fakes.rs", "use tokio::sync::Mutex;"),
        (
            "http/mod.rs",
            "use axum::Router;\nuse crate::state::AppState;\nmacro_rules! problem { () => {} }",
        ),
    ]
    .map(|(file, source)| (file.to_owned(), source.to_owned()))
    .to_vec()
}

fn clean_tree_with(file: &str, extra: &str) -> Vec<(String, String)> {
    let mut tree = clean_tree();
    match tree.iter_mut().find(|(path, _)| path == file) {
        Some((_, source)) => *source = format!("{source}\n{extra}"),
        None => tree.push((file.to_owned(), extra.to_owned())),
    }
    tree
}

#[test]
fn a_tree_that_meets_the_rule_has_no_breach() {
    assert_eq!(breaches(&clean_tree(), MANIFEST), Vec::<String>::new());
}

#[test]
fn each_name_a_use_case_may_not_use_is_a_breach_where_it_stands() {
    let mut wrong = Vec::new();
    for (source, what) in [
        ("use axum::Json;", "names axum"),
        ("fn f() -> axum::Json<u8> { todo!() }", "names axum"),
        ("fn f(_: ::axum::Json<u8>) {}", "names axum"),
        ("use axum as web;", "names axum"),
        ("fn f(_: sqlx::Error) {}", "names sqlx"),
        ("use netroll_adapters::pg::Store;", "names netroll_adapters"),
        ("use tower::ServiceExt;", "names tower"),
        ("use tokio::sync::Mutex;", "names tokio"),
        ("extern crate alloc;", "declares an extern crate"),
        ("use crate::http::rfc3339;", "names crate::http::rfc3339"),
        (
            "fn f() { crate::http::rfc3339(1); }",
            "names crate::http::rfc3339",
        ),
        (
            "use crate::{undefinable::Undefinable, http::rfc3339};",
            "names crate::http::rfc3339",
        ),
        (
            "use crate::{ws::{hub::SessionHub, publisher::P}};",
            "names crate::ws::publisher::P",
        ),
        ("use crate::ws;", "names crate::ws"),
        ("use crate::ws::hubbub::X;", "names crate::ws::hubbub::X"),
        ("use crate as app;", "names crate"),
        ("use crate::{self as app};", "names crate::self"),
        ("use crate::*;", "names crate::*"),
        ("use crate::enrichment::*;", "names crate::enrichment::*"),
        ("use super::super::http;", "climbs out of use_cases"),
        ("use super::{super::http};", "climbs out of use_cases"),
        ("use self::super::super::http;", "climbs out of use_cases"),
        (
            "mod inner { use super::super::super::http; }",
            "climbs out of use_cases",
        ),
        ("fn f(_: State<LiveState>) {}", "names LiveState"),
        ("fn f(_: &AppState) {}", "names AppState"),
        ("fn f() -> ApiError { todo!() }", "names ApiError"),
        (
            "#[path = \"../http/mod.rs\"] mod http;",
            "redirects a module",
        ),
        (
            "#[cfg_attr(all(), path = \"../http/mod.rs\")] mod http;",
            "redirects a module",
        ),
        (
            "fn f() { std::net::TcpStream::connect(1); }",
            "names std::net::TcpStream::connect",
        ),
        ("use std::{fs, sync::Arc};", "names std::fs"),
        ("use std as s;", "names std"),
        ("use std::*;", "names std::*"),
        ("fn f() { problem!(1); }", "expands problem!"),
        (
            "macro_rules! outside { ($r:tt) => { $r::http::X } } fn f(_: outside!(crate)) {}",
            "names crate",
        ),
        ("include!(\"../http/mod.rs\");", "includes a file"),
    ] {
        let found = breaches(&clean_tree_with("use_cases/act.rs", source), MANIFEST);
        let line = USE_CASE.lines().count() + 2;
        if found != [format!("use_cases/act.rs:{line} {what}")] {
            wrong.push(format!("{source}: {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "not one breach:\n{}", wrong.join("\n"));
}

#[test]
fn how_far_a_path_may_climb_depends_on_the_file_it_is_in() {
    for (file, source, is_breach) in [
        ("use_cases/mod.rs", "use super::http;", true),
        (
            "use_cases/deep/act.rs",
            "use super::super::other::H;",
            false,
        ),
        (
            "use_cases/deep/act.rs",
            "use super::super::super::http;",
            true,
        ),
        ("use_cases/deep/mod.rs", "use super::other::H;", false),
        ("use_cases/deep/mod.rs", "use super::super::http;", true),
    ] {
        let found = breaches(&clean_tree_with(file, source), MANIFEST);
        assert_eq!(!found.is_empty(), is_breach, "{file}: {source}: {found:?}");
    }
}

#[test]
fn tokio_is_for_tests_alone() {
    for (file, source, is_breach) in [
        ("use_cases/fakes.rs", "fn f() { tokio::spawn(g()); }", false),
        ("use_cases/other.rs", "fn f() { tokio::spawn(g()); }", true),
        (
            "use_cases/other.rs",
            "mod tests { use tokio::spawn; }",
            true,
        ),
        (
            "use_cases/other.rs",
            "#[cfg(test)] mod t { use tokio::spawn; }",
            false,
        ),
        (
            "use_cases/other.rs",
            "#[cfg(test)] mod t {} use tokio::spawn;",
            true,
        ),
    ] {
        let found = breaches(&clean_tree_with(file, source), MANIFEST);
        assert_eq!(!found.is_empty(), is_breach, "{file}: {source}: {found:?}");
    }
}

#[test]
fn an_allowed_module_may_not_pass_on_what_a_use_case_may_not_name() {
    for source in [
        "pub use crate::http::problem::ApiError;",
        "pub(crate) use crate::http::problem;",
        "pub(in crate::use_cases) use axum::Json;",
        "use crate::http::problem::Problem;\npub type Refusal = Problem;",
        "pub type Refusal = crate::http::problem::Problem;",
        "use axum::Json;\npub(crate) type Body = Json<u8>;",
        "pub type Body = axum::Json<u8>;",
        "impl std::ops::Deref for SessionHub { type Target = crate::state::AppState; }",
        "pub struct Door(pub(crate) crate::state::AppState);",
        "pub struct Door { id: u8, pub(crate) state: Vec<crate::state::AppState> }",
        "impl SessionHub { pub(crate) fn pool(&self) -> &sqlx::PgPool { todo!() } }",
        "pub async fn pool<F: Fn(u8) -> u8>(f: F) -> (u8, sqlx::PgPool) { todo!() }",
        "pub enum Door { Open(u8), State(crate::state::AppState) }",
        "pub trait Door { fn pool(&self) -> sqlx::PgPool; }",
        "#[path = \"../http/mod.rs\"]\npub mod web;",
        "#[cfg_attr(all(), path = \"../http/mod.rs\")]\npub mod web;",
        "include!(\"../http/mod.rs\");",
        "use crate::state::AppState as Whole;\npub fn whole() -> Whole { todo!() }",
        "use crate::{state::{self as s}};\npub fn whole() -> s::Whole { todo!() }",
        "use crate::state::*;\nfn f() {}",
        "use sqlx::*;\nfn f() {}",
        "mod inner { use super::super::super::state::*; }",
    ] {
        for file in ["ws/hub.rs", "ws/hub/inner.rs"] {
            let found = breaches(&clean_tree_with(file, source), MANIFEST);
            assert_eq!(found.len(), 1, "{source}: {found:?}");
            assert!(found[0].starts_with(&format!("{file}:")), "{found:?}");
        }
    }
}

#[test]
fn a_climbing_import_is_read_from_the_file_it_is_in() {
    for (file, source, is_breach) in [
        ("ws/hub.rs", "pub type P = super::publisher::P;", true),
        (
            "ws/hub.rs",
            "pub type L = super::locks::SessionLocks;",
            false,
        ),
        ("ws/hub/inner.rs", "pub type P = super::Channel;", false),
        (
            "ws/hub/inner.rs",
            "pub type P = super::super::cap::P;",
            true,
        ),
    ] {
        let found = breaches(&clean_tree_with(file, source), MANIFEST);
        assert_eq!(!found.is_empty(), is_breach, "{file}: {source}: {found:?}");
    }
}

#[test]
fn an_allowed_module_may_take_and_keep_what_a_use_case_may_not_name() {
    for source in [
        "pub(crate) fn new(state: crate::state::AppState) -> Self { todo!() }",
        "pub struct Kept { pub id: u8, state: crate::state::AppState }",
        "pub enum Kept { Id(u8) } fn f(state: crate::state::AppState) {}",
        "pub trait Kept { fn id(&self) -> u8; } fn f(state: crate::state::AppState) {}",
        "pub fn hub(&self) -> super::hub::SessionHub { let p: sqlx::PgPool; }",
        "fn pool(&self) -> sqlx::PgPool { todo!() }",
        "use crate::ws::locks::*;",
        "mod inner { use super::*; }",
        "mod inner { use super::super::locks::*; }",
        "use crate::state::LIMIT; fn f() -> u8 { LIMIT as u8 }\npub fn id() -> u8 { 1 }",
        "pub fn f() { let path = 1; }",
    ] {
        let found = breaches(&clean_tree_with("ws/hub.rs", source), MANIFEST);
        assert_eq!(found, Vec::<String>::new(), "{source}");
    }
}

#[test]
fn a_second_name_for_the_crate_is_a_breach_in_any_file() {
    let tree = clean_tree_with("lib.rs", "extern crate self as app;");
    assert_eq!(
        breaches(&tree, MANIFEST),
        ["lib.rs:1 declares an extern crate"]
    );
}

#[test]
fn an_allowance_nobody_uses_is_a_breach() {
    for (dropped, name) in [
        ("undefinable::Undefinable, ", "undefinable"),
        (", locks", "ws::locks"),
        ("use serde::Deserialize;", "serde"),
    ] {
        let mut tree = clean_tree();
        for (_, source) in &mut tree {
            *source = source.replace(dropped, "");
        }
        assert_eq!(
            breaches(&tree, MANIFEST),
            [format!("no use case names {name}: drop its entry")]
        );
    }
}

#[test]
fn a_walk_that_finds_no_use_case_is_a_breach() {
    let mut tree = clean_tree();
    tree.retain(|(file, _)| !file.starts_with(USE_CASES));
    assert!(!breaches(&tree, MANIFEST).is_empty());
}

#[test]
fn a_scan_that_cannot_find_what_it_guards_against_is_a_breach() {
    let mut stateless = clean_tree();
    stateless.retain(|(file, _)| file != "state.rs");
    assert_eq!(
        breaches(&stateless, MANIFEST),
        ["state.rs declares no state"]
    );

    let mut moved = clean_tree();
    moved.retain(|(file, _)| file != "ws/hub.rs");
    assert_eq!(breaches(&moved, MANIFEST), ["ws/hub.rs is gone"]);
}

#[test]
fn a_new_dependency_is_refused_until_it_is_listed() {
    let other_key = clean_tree_with("use_cases/act.rs", "use name::Thing;");
    assert_eq!(breaches(&other_key, MANIFEST), Vec::<String>::new());

    let tree = clean_tree_with("use_cases/act.rs", "use brand_new::Thing;");
    assert_eq!(breaches(&tree, MANIFEST), Vec::<String>::new());

    for added in [
        "brand-new = \"1\"\naxum =",
        "\"brand-new\" = \"1\"\naxum =",
        "brand-new.workspace = true\naxum =",
        "[dependencies.brand-new]\nversion = \"1\"\n[dependencies]\naxum =",
        "[target.'cfg(unix)'.dependencies]\nbrand-new = \"1\"\naxum =",
        "  brand-new = \"1\"\naxum =",
        "'brand-new' = \"1\"\naxum =",
        "[dependencies] # more\nbrand-new = \"1\"\naxum =",
    ] {
        let manifest = MANIFEST.replacen("axum =", added, 1);
        assert_eq!(breaches(&tree, &manifest).len(), 1, "{added}");
    }

    let dotted = format!("dependencies.brand-new = \"1\"\n{MANIFEST}");
    assert_eq!(breaches(&tree, &dotted).len(), 1, "a dotted key");
}
