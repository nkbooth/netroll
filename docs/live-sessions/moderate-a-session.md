---
title: "Moderate a session"
description: "Remove a station or block a disruptive account from a live NetRoll session, with blocks enforced against the account rather than a callsign string."
docType: "howto"
audience: ["operator"]
lastVerified: "2026-12-03"
---

# Moderate a session

Remove an entry or block a disruptive operator from your net. Moderation is an NCS capability;
Loggers, Relays, and Participants are refused by the server.

## Prerequisites

- A [live session](start-and-close-a-session.md).
- The NCS or Owner role on that session.

## Steps

### Step 1: Remove a station

Run **Remove station…** from the magic bar or the **Session** menu, pick the station and
confirm. Or open the station's check-in and use the **Remove** under "NCS moderation" in the edit
dialog. The removal is recorded as an event and propagates live to every viewer.

![The magic bar reading Remove station, KD0XXX, with Confirm selected](../assets/screenshots/moderate-a-session-step-1.png)

This is not the same as **Remove check-in…**, which a Logger uses to take out a mistaken check-in;
see [log check-ins](log-check-ins.md#step-7-correct-a-check-in-in-the-edit-dialog). Moderation
goes ahead even while another operator is editing the check-in.

Removal takes the entry out of this session. It doesn't stop the operator from checking back in.

### Step 2: Block an account

To stop someone rejoining, run **Block station…** from the magic bar or the **Session** menu,
pick the station and confirm, or use **Remove & block** under "NCS moderation" in the edit
dialog. It removes the check-in and blocks the account behind it.
**Block station…** and **Remove & block** are offered only for stations that checked themselves
in, since those are the ones with an account behind them.

![The magic bar reading Block station, KB0XXX, with Confirm selected](../assets/screenshots/moderate-a-session-step-2.png)

The block is enforced against the **account**, not the callsign string, so the same user cannot
come back under a different callsign for this session.

## Verify

The removed entry is gone from the roster in every connected client within about two seconds. A
blocked account attempting to check back in to this session is refused.

![The strip confirming KB0XXX removed and blocked, and the roster heading down to 9 stations](../assets/screenshots/moderate-a-session-verify.png)

## Limits

**Blocks are session-scoped.** A block applies to the session you're running, not to the whole
net or the whole instance.

**Account-less callsigns can be removed but not blocked.** A block needs an account to attach
to. An entry logged for a callsign with no NetRoll account can be removed, but there's nothing
to block.

**Instance-level abuse is a separate path.** For behaviour that goes beyond one net, use the
**Report abuse** affordance. Reports are recorded and actioned by instance admins from the
[admin dashboard](../self-hosting/admin-dashboard.md) through a deliberately bounded set of
actions — view and resolve reports, look up an account, disable and re-enable accounts, and read
the audit log — and every admin action is audit-logged. There is no unbounded superuser path.

## Related guides

- [Grant roles and relays](grant-roles-and-relays.md)
- [Roles and permissions](../reference/roles-and-permissions.md)
- [Hand off net control](hand-off-net-control.md)
