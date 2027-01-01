---
title: "Join a net"
description: "Find a live net on NetRoll, watch the roster update in real time, and check yourself in so net control knows you're there."
docType: "quickstart"
audience: ["participant"]
lastVerified: "2026-12-03"
---

# Join a net

Find a net that's running, watch it live, and check yourself in. Watching needs no account at
all; checking in needs a verified email and a callsign.

**Time:** ~3 minutes

## Prerequisites

- **Nothing, to watch.** Live sessions are publicly readable.
- **To check yourself in:** [an account with a reserved callsign](create-an-account.md). You can
  start watching first and set that up when you're ready.

## Steps

### Step 1: Find a net

Open the instance's directory. Nets are listed in sections by when they run: **On the air**
(live or paused now), **Next hour**, **Later today**, **Tomorrow** and **This week**. Each net
shows every way in, so you have what you need to tune in without opening it, and a line with
its category, type and place.

![The directory: the filter column beside the On the air section listing live nets, each with its ways in and its category, type and place](../assets/screenshots/join-a-net-step-1.png)

You can **filter** by search text, band, mode, connection kind, country, state, grid, category
and net type, and **sort** by time, name, category or type; sorting orders the nets within each
section. On a wide screen the filters are a column beside the list; on a narrower one they sit
above it, and on a phone most of them are behind **Filters**. A net matches a band, mode, or
connection-kind filter when any one of its ways in does — so a net you can only reach over
EchoLink, which has no band and no mode, is found by choosing **EchoLink** under **Connection
kind**, and the way in that matched is listed first. To read a net's description, open its own
page.

The filters and sort you pick go into the address bar, so the list you are looking at is
already a link: bookmark it, or send it to someone and they open the same filtered view. If
a link you were sent carries anything the page does not use — a tracking parameter, or a
misspelled filter — the page still loads and says which parameters it ignored.

Each upcoming net shows its start in your local time and in UTC, and, for nets starting today,
how long until it starts ("in 22 min"). A net on the air shows **Live** and the time since its
scheduled start. The directory does not say when a net is paused; the net's own page does.

The directory can be run from the keyboard: `/` jumps to Search, and the arrow keys (or `j` and
`k`) move through the nets. See the [keyboard reference](../reference/keyboard.md).

If someone sent you a link to an unlisted net, open that link instead. Unlisted nets never
appear in discovery. See [net visibility](../nets/net-visibility.md).

### Step 2: Watch the session

Open a live net. You see every way the net is reachable, the roster of stations that have
checked in, and the working-station highlight showing who net control is working right now.

![A live net's public page: the ways in, a Live status pill, elapsed time, and the roster with the working station highlighted by a coral bar](../assets/screenshots/join-a-net-step-2.png)

The connection status pill tells you whether you're **live**, **catching up** after a
reconnect, or **out of sync**. It always shows a colour, an icon, and a label together.

When net control closes the net, the page changes in place: the title is marked **Net closed**,
a **Closed** tag replaces the pill, the elapsed time becomes the net's fixed **Duration**, and
the check-in button goes away. A screen reader says "Net closed." once. A net that was already
closed when you opened it shows the same, without the announcement.

### Step 3: Check yourself in

Choose **Check in**. Your entry appears immediately as pending, then settles once the server
confirms it, and everyone watching sees it with a **Self** source badge.

![Your own roster row with a Self source badge, and the line You're checked in as N0XXX with Stay for comments and Check out buttons](../assets/screenshots/join-a-net-step-3.png)

If you haven't [created an account](create-an-account.md) or reserved a callsign yet, NetRoll
routes you through that and returns you to the check-in — you won't lose your place.

### Step 4: Set your staying status

Tell net control what to do with you:

| Status | What it tells net control |
|--------|---------------------------|
| **Staying for comments** | You want to come back for comments: net control sees you're still waiting when the roster comes back around. |
| **In and out** | Log the contact and move on. You're not waiting around for comments or traffic. |

![The bar under the roster: You're checked in as N0XXX, with the Stay for comments and Check out buttons](../assets/screenshots/join-a-net-step-4.png)

Change it at any time with **Switch to in and out** or **Stay for comments**, or **Check out**
entirely — all apply to your own check-in only.

If net control checked you in rather than you checking yourself in, the page says "Net control
checked you in — ask them to change it." and offers no controls: the check-in is theirs to
change.

Everything else on your entry is staff-only. Signal report, notes, precedence, and role are set
by net control or a logger, and the server refuses your attempt regardless of what the UI shows
you. That's deliberate: the log is net control's record of the net, not a self-service form.

## Verify

Your callsign is in the roster with a **Self** source badge. When you are the next station net
control will call, the your-turn indicator lights on your row — a cyan left bar, a **You** chip,
and "You're next up". Emergency traffic is called first, then the order net control set or, if
they set none, Priority before Routine; a station that did not answer is called once more at the
end of the round. That can be you even when your row sits above the station being worked right
now, and moving worked stations to the bottom never changes it.

![The roster with N0XXX at the bottom carrying a cyan left bar, a Self badge, a You chip and You're next up](../assets/screenshots/join-a-net-verify.png)

## Next steps

- **[Reserve a callsign](../account/reserve-a-callsign.md)** — format rules and changing it later.
- **[Sign in](../account/sign-in.md)** — how magic links work and what to do when one fails.
- **[Session lifecycle](../live-sessions/session-lifecycle.md)** — what happens when a net
  pauses or closes.
- **[Troubleshooting live sessions](../troubleshooting/live-sessions.md)** — when the roster
  stops updating.
