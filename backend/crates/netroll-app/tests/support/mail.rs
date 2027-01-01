// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The mailer fake: it records every send but the net summary.

use std::sync::Mutex;

use netroll_domain::ports::{BoxFuture, MailError, Mailer};

/// One recorded mail.
#[derive(Clone)]
pub struct SentMail {
    /// Which mail fired: `magic-link`, `email-change` or `email-change-notice`.
    pub kind: &'static str,
    /// The recipient.
    pub to: String,
    /// The link, or for the notice the new address.
    pub payload: String,
}

/// Records sends instead of speaking SMTP. `send_net_summary` keeps the port's
/// default, an error, so the delivery leg of a summary nobody planned for never succeeds.
/// The test sees that only if it reads the leg; one that sends summaries needs a
/// mailer of its own.
#[derive(Default)]
pub struct CapturingMailer {
    sent: Mutex<Vec<SentMail>>,
}

impl CapturingMailer {
    fn record(&self, kind: &'static str, to: &str, payload: &str) {
        self.sent.lock().expect("mailer lock").push(SentMail {
            kind,
            to: to.to_owned(),
            payload: payload.to_owned(),
        });
    }

    /// Every mail of `kind`, oldest first.
    pub fn of_kind(&self, kind: &str) -> Vec<SentMail> {
        self.sent
            .lock()
            .expect("mailer lock")
            .iter()
            .filter(|mail| mail.kind == kind)
            .cloned()
            .collect()
    }

    /// How many mails of any kind were sent.
    pub fn sent_count(&self) -> usize {
        self.sent.lock().expect("mailer lock").len()
    }

    /// Every sign-in link sent, oldest first.
    pub fn links(&self) -> Vec<String> {
        self.of_kind("magic-link")
            .into_iter()
            .map(|mail| mail.payload)
            .collect()
    }

    /// The most recent sign-in link; panics when none was sent.
    pub fn last_link(&self) -> String {
        self.links().pop().expect("a sign-in link was sent")
    }
}

impl Mailer for CapturingMailer {
    fn send_magic_link<'a>(
        &'a self,
        to: &'a str,
        link: &'a str,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        Box::pin(async move {
            self.record("magic-link", to, link);
            Ok(())
        })
    }

    fn send_email_change<'a>(
        &'a self,
        to: &'a str,
        link: &'a str,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        Box::pin(async move {
            self.record("email-change", to, link);
            Ok(())
        })
    }

    fn send_email_change_notice<'a>(
        &'a self,
        to: &'a str,
        new_email: &'a str,
    ) -> BoxFuture<'a, Result<(), MailError>> {
        Box::pin(async move {
            self.record("email-change-notice", to, new_email);
            Ok(())
        })
    }
}
