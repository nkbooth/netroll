---
title: "Troubleshoot signing in"
description: "Fix NetRoll magic-link problems: emails that never arrive, links that report as expired or used, rate limits, and email changes that don't take effect."
docType: "troubleshooting"
audience: ["participant", "operator"]
lastVerified: "2027-01-01"
---

# Troubleshoot signing in

NetRoll signs you in with a single-use emailed link and has no passwords, so nearly every
sign-in problem is an email problem. Fixes are grouped by what you see.

## No email arrives

**Symptoms:** You requested a link and nothing shows up, or the page said the server didn't answer
in time.

**Cause:** "Check your email" means the request reached the server, not that an email was sent:
the page says the same when the server sends nothing or the mail fails. If the page said the server
didn't answer in time, NetRoll gave up waiting after 25 seconds, and the link may still have been
sent.

**Fix:**

1. If the server didn't answer in time, check your inbox before you ask again.
2. Check spam and any quarantine.
3. Confirm you typed the address correctly, then request again.
4. If you're on a self-hosted instance, check the instance's SMTP settings and sender domain.
   See [troubleshooting self-hosting](self-hosting.md).
5. In local development, look in Mailpit at `http://localhost:8025` rather than a real inbox.

**Verify:** The email arrives and the link signs you in.

---

## The link says it's expired or already used

**Symptoms:** Following the link gives a message that it's no longer valid.

**Cause:** Magic links work once and last 15 minutes. Opening one twice, or after that time, hits
this.

**Fix:**

1. Request a fresh link.
2. Open the newest email.
3. Open it in the browser you want to be signed in to.

**Verify:** The new link signs you in and you stay signed in after a reload.

---

## Requests are rejected with a rate-limit error

**Symptoms:** Requesting a link returns HTTP 429 or a "too many requests" message.

**Cause:** Magic-link requests are rate-limited, for one email address and for one network address,
to blunt abuse.

**Fix:**

1. Wait about five minutes. A refused request doesn't lengthen the wait.
2. Check your inbox in the meantime — an earlier link may already be there and still valid.

**Verify:** A later request succeeds and the email arrives.

---

## You're signed in but actions are blocked

**Symptoms:** You can browse, but creating a net or checking in is refused or routes you
elsewhere.

**Cause:** Three different gates look similar from the outside: consent not recorded, no
callsign reserved, or an account cap reached.

**Fix:**

1. Accept the terms if you're prompted. Gated actions stay blocked until consent is recorded.
2. [Reserve a callsign](../account/reserve-a-callsign.md). Self-check-in and net ownership both
   require one. While you have none, a **Warning** banner under the header says so on every app
   page and links to your profile.
3. If net creation specifically is refused, you may be at the instance's cap on active nets —
   the default is 7. Archive a net you no longer run.

**Verify:** The action you wanted is available.

---

## An email change didn't take effect

**Symptoms:** You requested a new identifying email and your account still shows the old one.

**Cause:** The change requires you to prove control of the **new** address. Until you open the
link sent there, the old email remains in effect.

**Fix:**

1. Check the inbox of the **new** address, including spam.
2. Open the link there.
3. Sign in again — completing the change invalidates existing sessions on purpose.

If the page says the address is already used, another account has it. Email identity is unique per
instance.

**Verify:** Your profile shows the new address, and a fresh magic link sent to it signs you in.

---

## Get help

File an issue at
[github.com/nkbooth/netroll/issues](https://github.com/nkbooth/netroll/issues)
with the instance you're using and what you saw.

If you're the operator of a self-hosted instance, check the app logs first — mail failures are
logged, and the credentials themselves never are.

## Related pages

- [Sign in](../account/sign-in.md)
- [Reserve a callsign](../account/reserve-a-callsign.md)
- [Troubleshoot self-hosting](self-hosting.md)
