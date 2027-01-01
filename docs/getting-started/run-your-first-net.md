---
title: "Run your first net"
description: "Create a net definition, start a live session, and log your first check-in on NetRoll. Covers sign-in, callsign reservation, and the operator console."
docType: "quickstart"
audience: ["operator"]
lastVerified: "2027-01-01"
---

# Run your first net

Create a net, take it live, and log a station checking in. By the end you'll have a live
session other operators can watch in real time.

**Time:** ~5 minutes

## Prerequisites

- **[An account with a reserved callsign](create-an-account.md)** — net ownership is gated on
  holding one. Takes about three minutes if you don't have one yet.
- A NetRoll instance — the public one, or [your own](../self-hosting/quickstart.md). The public
  instance is operated on a best-effort basis with no availability guarantee — no SLA is offered —
  so a net that needs one should self-host.

## Steps

### Step 1: Create a net

Go to **New net**. Four choices here change how the net behaves later, so they're worth a
moment:

| Choice | What it changes |
|--------|-----------------|
| **Mode**, on the first radio way in that has a frequency | The signal-report input your loggers get during the session. Phone → RS, CW → RST, digital → dB-SNR, FM/repeater → qualitative. Pick wrong and the field prompts for the wrong kind of report all net, though it accepts any short text. |
| **Type** | *Open* — stations call in freely. *Roll-call* — you work the roster in order. It tells people what to expect and is a directory filter; the console works the same either way. |
| **Visibility** | *Listed* — appears in discovery for anyone. *Unlisted* — never listed; people need a link you give them. See [net visibility](../nets/net-visibility.md). |
| **Frequency (MHz)**, in the first way to reach the net | The frequency this net's first way in is planned for. A session copies it and can be retuned mid-net without editing the definition. |

![The New net form with a title and description, Category club, Type Roll-call, Visibility set to Listed, and the Summary showing 7.230 MHz, 40m ssb](../assets/screenshots/run-your-first-net-step-1.png)

Fill in the title — what operators see first in the directory — and leave visibility at
**Listed** for now. A description is optional; it shows on the net's own page. Everything else
can be edited later without disturbing a net already running.

Save the net. The [full field set](../nets/create-a-net.md), including geography and repeater
details, is there when you need it.

### Step 2: Start the session

Open the net and choose **Start Net**. There is nothing to fill in — the session copies the
net's ways in as they stand right now, and you retune one of them from the session if you QSY.

![The net's edit page side panel: Visibility Listed, the Summary, Save changes and, under Start a live session, the Start Net button](../assets/screenshots/run-your-first-net-step-2.png)

The session is now `live`. It appears under **On the air** in the directory, and anyone —
signed in or not — can open it and watch.

### Step 3: Log a check-in

The operator console opens. Under the now-working strip at the top is the magic bar, the field
labelled **Check in or run an action**. Press `/` or `n` to put focus there.

![The console after a check-in: the confirmation KC0XXX checked in, 1 on the roster, the cleared magic bar holding focus, and KC0XXX on the roster as Staff-entered](../assets/screenshots/run-your-first-net-step-3.png)

Type a callsign and press `Enter`. The station is checked in, the bar clears, and focus stays in
it, ready for the next station. Every key the console answers to is in the
[keyboard reference](../reference/keyboard.md).

## Verify

The station you logged appears in the roster with a **Staff-entered** source badge, and every
way the net is reachable shows in the header at the top of the session.

![The console header for Valley Wednesday Net with its ways in HF 7.230 MHz and EchoLink 99998, and two roster rows each with a Staff-entered source badge](../assets/screenshots/run-your-first-net-verify.png)

Now open the net's public page in a second browser window. Signed out is fine. Its address is
the session's address with `/live/` in place of `/net-sessions/`. The check-in you logged is
already there, and the next one you log appears within a couple of seconds without a refresh.
That's the live stream working.

## Next steps

- **[Log check-ins](../live-sessions/log-check-ins.md)** — signal reports, staying status,
  precedence, and the edit dialog.
- **[Work the roster](../live-sessions/work-the-roster.md)** — the now-working strip and
  running rounds.
- **[Schedule a net](../nets/schedule-a-net.md)** — put your net on a recurring schedule so it
  shows up in the directory.
- **[Grant roles and relays](../live-sessions/grant-roles-and-relays.md)** — bring in a logger
  or a relay station.
- **[Export a log](../live-sessions/export-a-log.md)** — get CSV and ADIF out after you close.
