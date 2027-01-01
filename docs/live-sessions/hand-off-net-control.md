---
title: "Hand off net control"
description: "Transfer net control on a live NetRoll session, take control when the NCS drops out, and understand the paused, resumed, and auto-closed outcomes."
docType: "howto"
audience: ["operator"]
lastVerified: "2027-01-01"
---

# Hand off net control

Move net control to another operator — either deliberately, or because the current NCS dropped
out. A session has exactly one active NCS at a time, decided by the server.

## Prerequisites

- A [live session](start-and-close-a-session.md).
- To hand off deliberately: the NCS role.
- To take control of a paused session: the Owner, NCS or Logger role on it.

## Steps

### Step 1: Hand off deliberately

As the active NCS, run **Hand off NCS…** from the magic bar or the **Session** menu, pick the
operator, and confirm. The target must hold the NCS role on this session. An Owner gives someone
that role with **Grant role…** and **Net control** (see [grant roles and
relays](grant-roles-and-relays.md)); an NCS cannot. A co-owner is not offered as a target and cannot
be granted the role, but can take control once the net is paused. **Hand off NCS…** is offered once
someone else holds the role. The console checks again whenever you open the **Session** menu, the
magic bar lists its actions, or you grant or revoke a role, so a grant made from another console
counts too.

![The magic bar reading Hand off NCS, K0XXX, with Confirm selected](../assets/screenshots/hand-off-net-control-step-1.png)

The operator taking over needs the net's console open: without it, the net pauses until they open it
or someone takes control.

Control moves without interrupting the live stream. Viewers stay connected, the roster stays
put, and the change is reflected for everyone.

### Step 2: Recognize a stalled session

If net control closes their console, the net pauses within about 30 seconds. If their connection
drops without closing (a closed lid, a lost signal), it pauses once the server finds the connection
dead, which can take several minutes: don't wait for the pause to call net control by other means. A
server restart pauses every live net until its net control reconnects. Every viewer's status reads
**Paused**. The roster freezes and writes are suspended — nothing is lost, nothing moves.

![A paused net's public page with a slate Paused status and the roster](../assets/screenshots/hand-off-net-control-step-2.png)

### Step 3: Take control

As an owner, NCS or Logger on a paused session, choose **Take control**: it is the strip's one
button while the net is paused, and it is in the magic bar and the **Session** menu. Control
transfers to you and the session resumes. Your role does not change: a Logger who takes control
keeps a Logger's actions, so moving the roll call on, retuning, handing off and closing still
need an owner or an NCS.

![A paused console: the header marked Paused and the strip's one button, Take control](../assets/screenshots/hand-off-net-control-step-3.png)

### Step 4: Let the original NCS resume

If the original NCS reconnects before anyone takes control and before the session auto-closes,
the session resumes under them by itself, within about 30 seconds. There is nothing to
press: **Take control** is offered only while the session is paused.

### Step 5: Or let it auto-close

A session with no active NCS for 15 minutes is closed by a background job, which produces the
summary exactly as a manual close would. The job is idempotent, so it never closes a session
twice or produces a duplicate summary. Every console still open on the net moves to the summary,
which says "Closed automatically" and the time.

![The summary of a net closed by the background job: Net closed: EchoLink Tech Net, Closed automatically at 16:31Z, NCS N1CCK](../assets/screenshots/hand-off-net-control-step-5.png)

## Verify

After a handoff, the previous NCS's console no longer offers **Hand off NCS…**. The new NCS's
console offers it only if someone else holds the NCS role. It doesn't offer an owner, so
after an owner hands off, the new NCS can't hand control back to them from the console; the owner
can take control once the net is paused. Retuning and setting the working station follow the role, not who has control, so a
previous NCS who still holds the NCS role can still do both. Viewers never saw a disconnect.

![The new net control's console, Live, with the frequency control in the header and the strip offering Start with K0XXX](../assets/screenshots/hand-off-net-control-verify.png)

## What happens when

| Situation | Result |
|-----------|--------|
| NCS hands off deliberately | Control moves immediately; the stream is uninterrupted. |
| Net control's console closes, or its connection fails | Session pauses. Roster frozen, writes suspended, **Paused** shown to all. |
| Owner, NCS or Logger takes control | Session resumes under the new NCS. |
| Original NCS returns before anyone takes control | The session resumes under them by itself. |
| No active NCS for 15 minutes | A background job closes the session and produces its summary. |

## Related guides

- [Session lifecycle](session-lifecycle.md)
- [Grant roles and relays](grant-roles-and-relays.md)
- [Start and close a session](start-and-close-a-session.md)
- [Troubleshooting live sessions](../troubleshooting/live-sessions.md)
