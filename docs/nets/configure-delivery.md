---
title: "Configure delivery"
description: "Set per-net email, webhook and Discord targets so NetRoll delivers the session summary automatically when a net closes, with HMAC-signed webhooks and SSRF-safe egress."
docType: "howto"
audience: ["operator"]
lastVerified: "2027-01-01"
---

# Configure delivery

Have NetRoll send the session summary somewhere the moment a net closes. Delivery is per net,
optional, and off until you configure a target.

## Prerequisites

- [A net definition you own](create-a-net.md). Only owners can change delivery targets.
- For email: everyone you want to mail has a NetRoll account and owns this net or holds net
  control, logger or relay on one of its sessions. Summaries go to no one else.
- For a generic webhook: an HTTPS endpoint on a publicly-routable address that can verify an HMAC
  signature.
- For Discord: permission to manage webhooks in the target channel's server, so you can create
  one and copy its URL. Discord verifies nothing and there is no signature to implement.

## Steps

### Step 1: Open the net's delivery configuration

Open your net and go to its delivery configuration.

![The Delivery section of the net's edit page with no targets: Add email, empty Webhook URL and Discord webhook URL fields, and Save delivery](../assets/screenshots/configure-delivery-step-1.png)

### Step 2: Add email targets

Add up to 10 email addresses. Each one receives the session summary when a session of this
net closes.

Each address must be the one a member of this net's staff signs in with: an owner, or someone
who holds net control, logger or relay on any session of this net, past or current. A role
since removed, or changed to participant, doesn't count. Their account must be active, not
disabled or waiting to be deleted. Save refuses any other address and highlights its
row, so a summary can't be pointed at a stranger's inbox. Use the address the person signs in
with, which may not be the one you know them by.

![Delivery emails with owner@example.com and kb0xxx@example.com entered, each with a Remove button, and Add email](../assets/screenshots/configure-delivery-step-2.png)

### Step 3: Add a generic webhook target

Add an HTTPS URL. This is the machine-readable destination: NetRoll POSTs a signed JSON payload
carrying the whole roster. NetRoll validates it against the egress safety rules when you save it, and
rejects a URL it won't be allowed to call:

- HTTP is refused — HTTPS only.
- A literal loopback, link-local, private (RFC 1918 / ULA) or cloud-metadata IP address is
  refused.

![The Webhook URL field holding https://example.net/netroll/summary](../assets/screenshots/configure-delivery-step-3.png)

Save doesn't look a hostname up. At delivery NetRoll resolves it and refuses one that points at
any of those addresses, and that delivery is recorded as failed.

### Step 4: Add a Discord target

In Discord, open **Server settings → Integrations → Webhooks**, create a webhook for the channel
you want the announcement in, and copy its URL. Paste that URL into the net's **Discord webhook
URL** field.

![The Discord webhook URL field holding a placeholder webhook URL, with the warning that the URL is a credential](../assets/screenshots/configure-delivery-step-4.png)

**That URL is a credential — treat it like a password.** Its bearer token is in the URL itself, so
anyone who has it can post to that channel indefinitely. If it leaks, delete the webhook in
Discord and create a new one; there is nothing to rotate on the NetRoll side. See
[Discord message](../reference/discord-message.md) for the full posture and for what the
announcement contains.

NetRoll posts a short announcement — the net's name, the frequency, the window, the number of
check-ins, and a link back to the session — and never the roster itself.

### Step 5: Save

Save the configuration. The first save with a webhook URL shows the webhook's signing secret, once:
copy it then, because your endpoint needs it to verify signatures. With no email addresses, no
webhook and no Discord URL, no delivery is attempted — the on-screen summary and the [CSV and ADIF
downloads](../live-sessions/export-a-log.md) are still available.

![The saved Delivery section: two emails, the webhook and Discord URLs, a note that a webhook signing secret is set, and Save delivery](../assets/screenshots/configure-delivery-step-5.png)

## Verify

Close a session of this net. Each configured address that still belongs to the net's staff
receives the summary; your webhook endpoint
receives a POST carrying an HMAC signature you can verify against the payload; and your Discord
channel shows the announcement embed. The
[webhook payload reference](../reference/webhook-payload.md) documents every field of the signed
request and shows a full example, and the
[Discord message reference](../reference/discord-message.md) does the same for the announcement.

![The summary email for Valley Wednesday Net: start and close times, duration, participants, ways in and the roster, and a line saying the CSV and ADIF exports are attached](../assets/screenshots/configure-delivery-verify.png)

## How delivery behaves

Delivery runs at least once, so a send that timed out is tried again and can arrive twice. Every
configured target is delivered to independently, and a target that fails permanently is recorded as
failed without blocking the others — one dead webhook doesn't stop the emails, and a rate-limited
Discord channel doesn't stop the webhook.

Who may receive is checked again when each summary is sent. If an address stopped qualifying
after you saved it, because that co-owner was removed, their account was disabled or is being
deleted, or they changed the email they sign in with, that address is skipped. It is not sent,
and it doesn't use any of the mail budget. The address stays on the list until you remove it,
and it receives summaries again if that person qualifies again. Removing a role on a live
session doesn't stop someone's summaries if they still hold net control, logger or relay on an
earlier session: remove their address to stop them.

The upgrade that introduced this rule cleaned every net's stored list once. It removed each
address that did not belong to the net's staff at that moment. That includes staff whose
account was disabled, waiting to be deleted or not yet verified, and anyone whose only role was
participant. Those addresses are gone from the list, not skipped: add them again once the
person qualifies.

Summary emails draw on an instance-wide budget that the instance's operator sets: one per
recipient per close (see [Outbound mail budgets](../reference/configuration.md#outbound-mail-budgets)).
When that budget is spent, a recipient whose summary comes up for its first send misses that
summary: it is recorded as failed and is not sent later. A recipient the budget has admitted
keeps the retries described below, and a retry draws nothing more. The close itself is never held
up, and the webhook and Discord targets do not draw on the budget.

Delivery is also durable. The moment a session closes, NetRoll records what it owes to each target
in the database, in the same write that closes the session, and the sends run in the background. A
target that is down for longer than the first quick retries cover is retried on a slower schedule
for about two hours — so after an outage a summary may arrive minutes late rather than not at all —
and a delivery interrupted by a NetRoll restart is picked up when the instance comes back. Email
retries carry a stable message id so a mail client that already has the summary can recognise a
repeat (most do; none is obliged to), and the webhook carries its delivery id for the same reason. A
Discord announcement carries no such id, so one that timed out can appear twice. The exception is an
announcement that was mid-post when the instance crashed or was killed: NetRoll cannot tell whether
it landed and will not risk posting it twice, so that one announcement is recorded as failed rather
than resent. A clean stop (`SIGTERM`, as `podman compose` sends on an upgrade) waits up to 8 seconds
for a send already under way to finish, so this case needs a crash, a kill, or a send still running
after those 8 seconds.

The three targets carry deliberately different things: the email is a human summary with the full
log attached as CSV and ADIF, the generic webhook is a signed machine-readable payload with every
roster field, and the Discord announcement is a short rendered message with a link back and no
roster at all.

## Troubleshooting

**Save delivery is unavailable and the panel shows Try again.** The panel could not read this
net's stored targets, and the message above the button says why. Save delivery and Clear
delivery stay unavailable until it has, because saving an empty panel would replace the stored
targets. Choose **Try again**; once the stored targets appear, the panel works as usual.

**An email address was rejected on save, and its row is highlighted.** That address doesn't
belong to an owner of this net or to anyone who holds net control, logger or relay on one of
its sessions (a grant later removed or changed to participant no longer counts), or that
account is disabled or being deleted. Make the person a co-owner, or give
them one of those roles on a session, then save again. Or use the address they sign in with.

**A webhook URL was rejected on save.** It's not HTTPS, it's malformed, or it names a private or
reserved IP address. A hostname that resolves to one is accepted on save and refused at delivery:
NetRoll won't let a user-supplied URL reach an instance's internal network. The same rules apply to
the Discord URL — there is no exemption for `discord.com`.

**The Discord announcement stopped arriving.** A deleted webhook returns `404`, and NetRoll stops
using it immediately rather than retrying — Discord temporarily restricts callers that keep
hammering a dead webhook. Create a new webhook in Discord and paste the new URL.

**One address stopped getting summaries.** It no longer belongs to the net's staff, so it is
skipped at send time (see "How delivery behaves"). Check that the person is still an owner, or
still holds net control, logger or relay on at least one of its sessions (a grant later removed
or changed to participant no longer counts), and that they haven't changed the email they sign
in with. If the address is missing from the list altogether, the upgrade described there removed
it.

**Nothing was delivered.** Delivery fires on session *close*. A session that was auto-closed by the
abandoned-session job delivers the same way; a session still live has not delivered yet. If the
session is closed and a target was unreachable, wait: retries continue for about two hours, and a
summary that arrives late was not lost. A target that has been down for longer than that, or that
refused the delivery outright (a deleted Discord webhook, an endpoint answering `4xx` other than
`429`), is recorded as failed and not retried — fix the target, and the next session's close
delivers normally. A summary email that the instance's mail budget refused is recorded as failed and
not retried either; nothing needs fixing on the net, and a later close sends normally once the
budget has refilled, unless the operator has set the budget below the number of addresses on the
list.

## Related guides

- [Webhook payload reference](../reference/webhook-payload.md) — the exact request your endpoint
  receives, and how to verify its signature
- [Discord message reference](../reference/discord-message.md) — the announcement embed, its caps,
  and why it is not signed
- [Export a log](../live-sessions/export-a-log.md)
- [Start and close a session](../live-sessions/start-and-close-a-session.md)
- [Configuration reference](../reference/configuration.md) — SMTP settings the instance needs
  for email delivery to work at all
