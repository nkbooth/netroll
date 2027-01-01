// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Captures every tracing event on the test's thread as structured fields, so
//! a test can assert a field's value rather than search rendered text.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::subscriber::DefaultGuard;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

/// One captured event: its level, target, message and every other field,
/// each rendered the way the default formatter would print it.
#[derive(Debug, Clone)]
pub struct CapturedEvent {
    pub level: Level,
    pub target: String,
    pub message: String,
    pub fields: BTreeMap<String, String>,
}

impl CapturedEvent {
    /// The value of `name`, when the event carries it.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }

    /// The message, the target and every field value, for an "appears
    /// nowhere" assertion.
    fn rendered(&self) -> String {
        let mut text = format!("{} {} {}", self.level, self.target, self.message);
        for (name, value) in &self.fields {
            text.push_str(&format!(" {name}={value}"));
        }
        text
    }
}

/// Holds the capture installed on this thread until dropped.
pub struct LogCapture {
    events: Arc<Mutex<Vec<CapturedEvent>>>,
    _guard: DefaultGuard,
    _second_dispatcher: tracing::Dispatch,
}

impl LogCapture {
    /// Installs the capture as this thread's default subscriber, at every level.
    ///
    /// A current-thread `#[tokio::test]` (the default flavor) runs its server
    /// tasks on this same thread, so their events are captured too.
    pub fn start() -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        // tracing-core caches each callsite's interest process-wide when it is first reached.
        // While only one dispatcher has ever been registered it asks the reaching thread's
        // default rather than every live dispatcher, so a sibling test's thread caches "never"
        // and this capture goes blind to that callsite. A second live dispatcher makes
        // registration consult all of them.
        let second_dispatcher =
            tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let subscriber = tracing_subscriber::registry().with(CaptureLayer {
            events: events.clone(),
        });
        let guard = tracing::subscriber::set_default(subscriber);
        Self {
            events,
            _guard: guard,
            _second_dispatcher: second_dispatcher,
        }
    }

    /// Every event captured so far.
    pub fn events(&self) -> Vec<CapturedEvent> {
        self.events.lock().expect("capture lock").clone()
    }

    /// The events at `level` that carry `field` with exactly `value`.
    pub fn with_field(&self, level: Level, field: &str, value: &str) -> Vec<CapturedEvent> {
        self.events()
            .into_iter()
            .filter(|event| event.level == level && event.field(field) == Some(value))
            .collect()
    }

    /// Every captured event rendered as one text, for "appears nowhere".
    pub fn text(&self) -> String {
        self.events()
            .iter()
            .map(CapturedEvent::rendered)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

struct CaptureLayer {
    events: Arc<Mutex<Vec<CapturedEvent>>>,
}

impl<S: Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = FieldVisitor::default();
        event.record(&mut visitor);
        let metadata = event.metadata();
        self.events
            .lock()
            .expect("capture lock")
            .push(CapturedEvent {
                level: *metadata.level(),
                target: metadata.target().to_owned(),
                message: visitor.message,
                fields: visitor.fields,
            });
    }
}

#[derive(Default)]
struct FieldVisitor {
    message: String,
    fields: BTreeMap<String, String>,
}

impl Visit for FieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.store(field, value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.store(field, format!("{value:?}"));
    }
}

impl FieldVisitor {
    fn store(&mut self, field: &Field, value: String) {
        if field.name() == "message" {
            self.message = value;
        } else {
            self.fields.insert(field.name().to_owned(), value);
        }
    }
}
