---
title: "Grant roles and relays"
description: "Grant logger, relay and net control roles on a NetRoll session so other operators can log check-ins, including stations net control can't hear."
docType: "howto"
audience: ["operator"]
lastVerified: "2026-12-03"
---

# Grant roles and relays

Bring other operators into the console. A logger shares the typing; a relay checks in stations
you can't hear from your location.

> This page is about the **role** — an account you let log check-ins on this session. To record
> **which station relayed one particular check-in**, use the **Relayed by** field on the entry;
> see [Log check-ins](log-check-ins.md#step-6a-record-who-relayed-the-station). Neither implies
> the other.

## Prerequisites

- A [live session](start-and-close-a-session.md).
- The Owner or NCS role on that session — a role may only manage roles below its own level.

## Steps

### Step 1: Run Grant role…

Run **Grant role…** from the magic bar or the **Session** menu.

![The Session menu open with Grant role among its items](../assets/screenshots/grant-roles-and-relays-step-1.png)

### Step 2: Pick the operator and the role

Pick the operator: any station on the roster, or type a callsign that is not on it and choose
**Grant to** that callsign. The callsign must belong to a NetRoll account. Then pick **Logger**
for an operator who should log check-ins alongside you, or **Relay** for a station that will
pass along check-ins from operators outside your range. An Owner also sees **Net control**,
which makes the operator someone the active NCS can
[hand control to](hand-off-net-control.md); an NCS cannot grant it, as no role may grant its own
level.

![The magic bar running Grant role for K0XXX, offering Relay, Logger and Net control](../assets/screenshots/grant-roles-and-relays-step-2.png)

The grant is scoped to this session. A role carries no authority on any other net, and the
server enforces that at the object level — a granted operator acting on a different net is
refused with HTTP 403.

### Step 3: Let the relay work

A relay checks stations in from the magic bar of the same session you are running, without a
signal report. Each check-in carries a **Staff-entered** source badge on the roster, the edit
dialog names the relaying operator on its **Logged by** line, and the
[CSV export](export-a-log.md) names them as the one who entered it, so the log shows who put it
there.

![A Relay's console: the magic bar with KG0XXX typed, Staying, Way in and Relayed by fields and no Report field](../assets/screenshots/grant-roles-and-relays-step-3.png)

On a wide screen the relay sets the way in, staying status and relaying station in the magic
bar's fields as it checks a station in. On a phone the bar has no fields, so the confirmation
offers **Details**: on a check-in the relay logged itself, it may set **Came in on**, **Relayed
by** and **Staying** there, and nothing else. The same short version opens from the roster on
any check-in the relay logged itself, except while the net is paused. See
[Log check-ins](log-check-ins.md#step-3-add-the-optional-details-on-the-same-line).

### Step 4: Revoke when the net ends

Run **Revoke role…** and pick the grant; each is listed by callsign and role. Grants don't carry
over to the next session of the net — grant them again next time.

![The magic bar running Revoke role, listing W0XXX Logger, KA0XXX Relay and AB0XX Logger](../assets/screenshots/grant-roles-and-relays-step-4.png)

## Verify

Ask the granted operator to log a check-in. It appears in the roster with a **Staff-entered**
badge, opening it shows them on the **Logged by** line, and the CSV export names them as the
operator who entered it. Ask
them to attempt something above their level — closing the session, or granting a role — and the
server refuses it.

![The roster with KG0XXX, relayed by KC0XXX, checked in by the Relay with a Staff-entered badge](../assets/screenshots/grant-roles-and-relays-verify.png)

## Role hierarchy

Capabilities nest: **Owner ⊃ NCS ⊃ Logger ⊃ Relay ⊃ Participant**. Every authorization decision
is made server-side from the acting role's capabilities against the specific object; no
client-supplied role or id is trusted.

See [roles and permissions](../reference/roles-and-permissions.md) for the full capability
table.

## Related guides

- [Log check-ins](log-check-ins.md)
- [Hand off net control](hand-off-net-control.md)
- [Manage owners](../nets/manage-owners.md) — definition ownership, a separate axis from
  session roles
- [Moderate a session](moderate-a-session.md)
