// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Every committed write reaches the live sockets through `CommitPublisher`,
//! which follows a commit's events with the next station at that commit's seq.
//! A direct hub publish would stream events with no next frame after them.

mod support;

use support::source_scan::{
    at_line, code_only, enclosing_function, mentions, next_word_is, previous_word, source_files,
    statement_start,
};

// The one module allowed to publish events and next deltas, relative to `src/`.
const PUBLISHER: &str = "ws/publisher.rs";

// The hub itself, which defines the methods and tests them directly.
const HUB: &str = "ws/hub.rs";

// Each way a caller can reach the hub's event or next-delta publish: a method
// call, or a path call through the type, an alias or `<SessionHub>::`. The lock
// publish (`.publish_lock(`) is advisory and owner-only, and stays outside.
const PUBLISH_CALLS: [&str; 4] = [
    ".publish(",
    ".publish_next(",
    "::publish(",
    "::publish_next(",
];

// Comment lines name the methods in prose; only code lines count.
fn publish_calls(source: &str) -> Vec<(usize, &str)> {
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| PUBLISH_CALLS.iter().any(|call| line.contains(call)))
        .map(|(index, line)| (index + 1, line.trim()))
        .collect()
}

#[test]
fn only_the_commit_publisher_publishes_events_and_next_deltas() {
    let files = source_files();
    assert!(
        files.len() > 5,
        "the src/ walk found only {} files, so the check below would be vacuous",
        files.len()
    );
    let offenders: Vec<String> = files
        .iter()
        .filter(|(path, _)| path != PUBLISHER && path != HUB)
        .flat_map(|(path, source)| {
            publish_calls(source)
                .into_iter()
                .map(move |(line, text)| format!("{path}:{line}: {text}"))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "publish through CommitPublisher instead:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_commit_publisher_is_where_both_publishes_happen() {
    let files = source_files();
    let (_, publisher) = files
        .iter()
        .find(|(path, _)| path == PUBLISHER)
        .expect("the publisher module exists");
    let calls = publish_calls(publisher);
    for call in [".publish(", ".publish_next("] {
        assert!(
            calls.iter().any(|(_, text)| text.contains(call)),
            "the publisher no longer calls {call}, so the scan above guards nothing"
        );
    }
}

// The module that holds the publisher for a handler's own step: it hands it only to a
// task the request deadline cannot drop, so a commit the handler has seen is
// never left unpublished by a 503.
const DETACHED_TAIL: &str = "post_commit.rs";

// The files that hold a publisher, each away from the request deadline. No other
// file may name the type, so nothing else can store one or ask the state for one.
const HOLDERS: [&str; 5] = [
    PUBLISHER,
    DETACHED_TAIL,
    ENRICHMENT,
    "presence_monitor.rs",
    STATE,
];

// The files that publish. A handler has only the tail's own method, so a
// publisher that reached one by a field or an accessor could not be used.
const PUBLISHING: [&str; 4] = [PUBLISHER, DETACHED_TAIL, ENRICHMENT, "presence_monitor.rs"];

// The files that may ask the state for a publisher.
const ASKING: [&str; 2] = [STATE, "main.rs"];

const ENRICHMENT: &str = "enrichment.rs";
const STATE: &str = "state.rs";
const ACCESSOR: &str = "AppState::commit_publisher";

const TYPE: &str = "CommitPublisher";

// Whether this mention gives the type a second name, or lets an extractor hand
// it out. Either would put it where the lists above do not look.
fn passes_the_type_on(chars: &[char], at: usize) -> bool {
    let start = statement_start(chars, at);
    let statement: String = chars[start..at].iter().collect();
    let mut words = statement.split_whitespace();
    let is_re_export =
        words.next().is_some_and(|word| word.starts_with("pub")) && words.any(|word| word == "use");
    is_re_export
        || !mentions(&chars[start..at], "type").is_empty()
        || !mentions(&chars[start..at], "FromRef").is_empty()
        || !mentions(&chars[start..at], "FromRequestParts").is_empty()
        || next_word_is(chars, at + TYPE.len(), "as")
}

// The one function that publishes in each file a handler can call into. A second
// could publish inline, where the request deadline drops it after the commit.
const PUBLISH_SITES: [(&str, &str); 2] = [
    (DETACHED_TAIL, "CommitTail::publish_committed"),
    (ENRICHMENT, "Enricher::run"),
];

const TAIL: &str = "CommitTail";
// Where the tail is made and given to the spawned step.
const TAIL_HANDOVER: &str = "PostCommit::after_commit";
// Where the late fill, which publishes, is put on its own task.
const FILL_SPAWN: &str = "Enricher::spawn";

fn is_inside(chars: &[char], at: usize, function: &str) -> bool {
    enclosing_function(chars, at).as_deref() == Some(function)
}

fn publishes_off_its_site(file: &str, chars: &[char], at: usize) -> bool {
    PUBLISH_SITES
        .iter()
        .any(|(pinned, site)| *pinned == file && !is_inside(chars, at, site))
}

// Any associated call, `CommitPublisher::x` or `<CommitPublisher>::x`, under any
// spacing. `for_unit_tests` is let through because it exists only in a unit-test
// build. In a server build only the accessor adds the test-only delay and panic,
// so a build anywhere else outside the publisher's own file is a breach.
fn builds_one_off_the_accessor(file: &str, chars: &[char], at: usize) -> bool {
    let rest: String = chars[at + TYPE.len()..]
        .iter()
        .filter(|c| !c.is_whitespace())
        .take(">::for_unit_tests(".len())
        .collect();
    let call = rest.strip_prefix('>').unwrap_or(&rest);
    call.starts_with("::")
        && !call.starts_with("::for_unit_tests(")
        && file != PUBLISHER
        && !(file == STATE && is_inside(chars, at, ACCESSOR))
}

// A tail named anywhere else in its file could reach code that awaits it inline.
fn hands_out_a_tail(file: &str, chars: &[char], at: usize) -> bool {
    file == DETACHED_TAIL
        && !["struct", "impl"].contains(&previous_word(chars, at).as_str())
        && !is_inside(chars, at, TAIL_HANDOVER)
}

// A second function on the tail could make one, as `Self`, without naming it.
fn adds_to_the_tail(file: &str, chars: &[char], at: usize) -> bool {
    file == DETACHED_TAIL
        && enclosing_function(chars, at + 1).is_some_and(|name| {
            name.starts_with("CommitTail::") && name != "CommitTail::publish_committed"
        })
}

// The late fill called off its own task, or opened to callers that could.
fn fills_inline(file: &str, chars: &[char], at: usize) -> bool {
    if file != ENRICHMENT {
        return false;
    }
    if previous_word(chars, at) == "fn" {
        return !mentions(&chars[statement_start(chars, at)..at], "pub").is_empty();
    }
    !is_inside(chars, at, FILL_SPAWN)
}

// Every place that could give a handler a publisher outside the detached tail.
fn publisher_breaches(files: &[(String, String)]) -> Vec<String> {
    let mut breaches = Vec::new();
    for (file, source) in files {
        let chars: Vec<char> = code_only(source).chars().collect();
        let file = file.as_str();
        let types = mentions(&chars, TYPE).into_iter().filter(|&at| {
            !HOLDERS.contains(&file)
                || passes_the_type_on(&chars, at)
                || file == STATE && !is_inside(&chars, at, ACCESSOR)
                || builds_one_off_the_accessor(file, &chars, at)
        });
        let calls = mentions(&chars, "publish_commit")
            .into_iter()
            .filter(|&at| !PUBLISHING.contains(&file) || publishes_off_its_site(file, &chars, at));
        let tails = mentions(&chars, TAIL)
            .into_iter()
            .filter(|&at| hands_out_a_tail(file, &chars, at));
        let tail_functions = mentions(&chars, "fn")
            .into_iter()
            .filter(|&at| adds_to_the_tail(file, &chars, at));
        let fills = mentions(&chars, "run")
            .into_iter()
            .filter(|&at| fills_inline(file, &chars, at));
        let asks = mentions(&chars, "commit_publisher")
            .into_iter()
            .filter(|_| !ASKING.contains(&file));
        for (name, at) in types
            .map(|at| (TYPE, at))
            .chain(calls.map(|at| ("publish_commit", at)))
            .chain(asks.map(|at| ("commit_publisher", at)))
            .chain(tails.map(|at| (TAIL, at)))
            .chain(tail_functions.map(|at| ("a function on CommitTail", at)))
            .chain(fills.map(|at| ("Enricher::run", at)))
        {
            breaches.push(format!("{} names {name}", at_line(file, &chars, at)));
        }
    }
    breaches
}

#[test]
fn a_request_handler_never_builds_a_publisher_under_the_request_deadline() {
    let breaches = publisher_breaches(&source_files());
    assert!(
        breaches.is_empty(),
        "publish from the task the deadline cannot drop instead:\n{}",
        breaches.join("\n")
    );
}

#[test]
fn every_way_to_hand_a_handler_a_publisher_is_a_breach() {
    let mut wrong = Vec::new();
    for (file, source) in [
        (
            "http/health.rs",
            "async fn healthz(State(p): State<CommitPublisher>) {}",
        ),
        (
            "http/health.rs",
            "use crate::ws::publisher::CommitPublisher as Publisher;",
        ),
        (
            "http/health.rs",
            "fn f(p: crate::ws::publisher::CommitPublisher) {}",
        ),
        (
            "http/health.rs",
            "fn f(s: &S) { let _ = s\n    .commit_publisher(); }",
        ),
        ("http/health.rs", "fn f(s: &S) { S::commit_publisher(s); }"),
        ("post_commit.rs", "fn f(s: &S) { s.commit_publisher(); }"),
        (
            "state.rs",
            "impl FromRef<AppState> for CommitPublisher { fn from_ref(s: &AppState) -> Self { s.commit_publisher() } }",
        ),
        (
            "state.rs",
            "use crate::ws::publisher::CommitPublisher as P;",
        ),
        (
            "state.rs",
            "impl AppState { fn commit_publisher(&self) { impl FromRef<AppState> for CommitPublisher { } } }",
        ),
        (
            "ws/mod.rs",
            "pub use publisher::CommitPublisher as Publisher;",
        ),
        (
            "ws/mod.rs",
            "async fn f(State(p): State<publisher::CommitPublisher>) {}",
        ),
        (
            "ws/publisher.rs",
            "impl<S> FromRef<S> for CommitPublisher where LiveState: FromRef<S> {}",
        ),
        ("ws/publisher.rs", "pub type Publisher = CommitPublisher;"),
        (
            "enrichment.rs",
            "pub(crate) use crate::ws::publisher::CommitPublisher;",
        ),
        (
            "http/health.rs",
            "async fn f(State(post): State<PostCommit>) { post.publisher().publish_commit(id, &[]).await; }",
        ),
        (
            "ws/mod.rs",
            "async fn f(State(e): State<Enricher>) { e.publisher.publish_commit(id, &[]).await; }",
        ),
        ("ws/mod.rs", "fn f(s: &S) { s.commit_publisher(); }"),
        (
            "ws/publisher.rs",
            "impl<S> FromRequestParts<S> for CommitPublisher {}",
        ),
        (
            "enrichment.rs",
            "use crate::ws::publisher::CommitPublisher as P;",
        ),
        (
            "post_commit.rs",
            "fn f(live: &LiveState) { CommitPublisher::new(live.hub.clone(), live.session_events.clone()); }",
        ),
        (
            "post_commit.rs",
            "fn f(live: &LiveState) { <CommitPublisher>::new(live.hub.clone(), live.session_events.clone()); }",
        ),
        (
            "enrichment.rs",
            "impl Enricher { fn f(&self) { CommitPublisher\n    ::new(self.hub.clone(), self.events.clone()); } }",
        ),
        (
            "post_commit.rs",
            "impl PostCommit { pub(crate) async fn publish_now(&self) { self.publisher.publish_commit(id, &[]).await; } }",
        ),
        (
            "post_commit.rs",
            "impl PostCommit { pub(crate) async fn publish_committed(&self) { self.publisher.publish_commit(id, &[]).await; } }",
        ),
        (
            "enrichment.rs",
            "impl Enricher { pub(crate) async fn publish_now(&self) { self.publisher.publish_commit(id, &[]).await; } }",
        ),
        (
            "post_commit.rs",
            "impl PostCommit { pub(crate) fn tail(&self) -> Tail { CommitTail { publisher: self.publisher.clone() } } }",
        ),
        (
            "enrichment.rs",
            "impl Enricher { pub(crate) async fn enrich_now(&self, r: R) -> O { self.run(r).await } }",
        ),
        (
            "enrichment.rs",
            "impl Enricher { pub(crate) async fn run(&self, r: R) -> O { todo!() } }",
        ),
        (
            "enrichment.rs",
            "impl Inline { async fn run(&self) { self.publisher.publish_commit(id, &[]).await; } }",
        ),
        (
            "post_commit.rs",
            "fn f(live: &LiveState) { CommitPublisher::over(live.hub.clone()); }",
        ),
        (
            "post_commit.rs",
            "fn f(live: &LiveState) { <CommitPublisher>::for_unit_tests_too(live.hub.clone()); }",
        ),
        (
            "presence_monitor.rs",
            "fn f(live: &LiveState) { CommitPublisher::new(live.hub.clone(), live.session_events.clone()); }",
        ),
        (
            "state.rs",
            "impl AppState { pub fn publisher(&self) -> CommitPublisher { self.commit_publisher() } }",
        ),
        (
            "state.rs",
            "impl Other { pub fn commit_publisher(&self) -> CommitPublisher { todo!() } }",
        ),
        (
            "post_commit.rs",
            "impl Other { fn after_commit(&self) -> Tail { CommitTail { publisher: self.publisher.clone() } } }",
        ),
        (
            "post_commit.rs",
            "impl From<&PostCommit> for CommitTail { fn from(post: &PostCommit) -> Self { Self { publisher: post.publisher.clone() } } }",
        ),
        (
            "post_commit.rs",
            "impl CommitTail { pub(crate) fn of(post: &PostCommit) -> Self { Self { publisher: post.publisher.clone() } } }",
        ),
    ] {
        let breaches = publisher_breaches(&[(file.to_owned(), source.to_owned())]);
        if breaches.len() != 1 {
            wrong.push(format!("{file}: {source}: {breaches:?}"));
        }
    }
    assert!(wrong.is_empty(), "not one breach:\n{}", wrong.join("\n"));
}

#[test]
fn the_detached_tail_and_the_accessor_may_name_the_publisher() {
    for (file, source) in [
        (
            "post_commit.rs",
            "struct CommitTail { publisher: CommitPublisher }
             impl CommitTail { async fn publish_committed(&self) { self.publisher.publish_commit(id, &[]).await; } }
             impl PostCommit { async fn after_commit<F: FnOnce(CommitTail) -> Fut>(&self, tail: F) {
                 let handle = CommitTail { publisher: self.publisher.clone() }; self.shutdown.spawn(tail(handle)); } }",
        ),
        (
            "presence_monitor.rs",
            "async fn stall(publisher: &CommitPublisher) { publisher.publish_commit(id, &[]).await; }",
        ),
        (
            "state.rs",
            "impl AppState { pub fn commit_publisher(&self) -> CommitPublisher { CommitPublisher::new() } }
             impl FromRef<AppState> for PostCommit { fn from_ref(s: &AppState) -> Self { Self::new(s.commit_publisher()) } }",
        ),
        (
            "enrichment.rs",
            "use crate::ws::publisher::CommitPublisher;
             pub(crate) struct Enricher { publisher: CommitPublisher }
             impl Enricher {
                 pub(crate) fn spawn(self) { tokio::spawn(async move { self.run().await }); }
                 async fn run(&self) { self.publisher.publish_commit(id, &[]).await; }
             }",
        ),
        (
            "ws/publisher.rs",
            "pub struct CommitPublisher { hub: Hub }
             impl CommitPublisher { pub fn new(hub: Hub) -> Self { Self { hub } } pub async fn publish_commit(&self) {} }
             fn rebuilt(hub: Hub) -> CommitPublisher { CommitPublisher::new(hub) }",
        ),
        (
            "post_commit.rs",
            "#[cfg(test)] fn f(hub: Hub) { CommitPublisher::for_unit_tests(hub); }",
        ),
        ("main.rs", "fn main() { monitor(state.commit_publisher()); }"),
        ("http/health.rs", "async fn f(tail: CommitTail) { tail.publish_committed(id, &[]).await; }"),
        ("http/health.rs", "// CommitPublisher\nfn f() { \"commit_publisher\"; }"),
    ] {
        assert_eq!(
            publisher_breaches(&[(file.to_owned(), source.to_owned())]),
            Vec::<String>::new(),
            "{file}: {source}"
        );
    }
}

#[test]
fn the_detached_tail_is_where_a_handlers_publisher_is_held_and_spawned() {
    let files = source_files();
    let (_, tail) = files
        .iter()
        .find(|(path, _)| path == DETACHED_TAIL)
        .expect("the post-commit module exists");
    // rustfmt breaks a long call chain across lines, so the calls are looked
    // for in the code with its whitespace removed.
    let code: String = code_only(tail)
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    for part in ["publisher:CommitPublisher", "shutdown.spawn("] {
        assert!(
            code.contains(part),
            "the post-commit module has no {part}, so the scan above guards nothing"
        );
    }
}

#[test]
fn the_publisher_a_unit_test_builds_exists_in_no_other_build() {
    let files = source_files();
    let (_, publisher) = files
        .iter()
        .find(|(path, _)| path == PUBLISHER)
        .expect("the publisher module exists");
    let code: String = code_only(publisher)
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    assert_eq!(code.matches("fnfor_unit_tests(").count(), 1);
    assert!(code.contains("#[cfg(test)]pub(crate)fnfor_unit_tests("));
}
