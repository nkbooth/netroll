---
title: "Start and close a session"
description: "Take a NetRoll net live, retune one of its ways in mid-net, and close the session to produce its summary and exports."
docType: "howto"
audience: ["operator"]
lastVerified: "2027-01-01"
---

# Start and close a session

Take a net live so stations can check in, and close it when the net is over. Starting a net is
an owner action; closing it takes the NCS role. The server enforces both.

## Prerequisites

- [A net definition you own](../nets/create-a-net.md), with its ways in already set up.

## Steps

### Step 1: Start the session

In **My Nets**, choose **Start net** on the net's row, or open the net and choose **Start Net**.
There is nothing to fill in. Each account may start 6 sessions in quick succession, then one every
20 minutes; past that, NetRoll asks you to wait before starting another. An attempt that is
refused, such as starting a net that is already live, counts toward the limit too.

![A net's row in My Nets with its Start net button](../assets/screenshots/start-and-close-a-session-step-1.png)

The session takes a snapshot of the definition as it stands right now — its **ways in**
included, copied by value — and renders from that snapshot for its whole life. Editing the net's
connection list afterwards does not move a session that is already running, which is what lets
you fix a typo in the net without repainting a net that is on the air.

Starting no longer asks for an operating frequency. A net can be reachable several ways at once,
or in no radio way at all, so there is no single frequency for a session to hold — each way in
carries its own.

The session is now `live`. If the net is Listed, it appears in the directory's **On the air**
section. Anyone with its live address can open it and watch, Listed or not. That address is the
console's address with `/live/` in place of `/net-sessions/`.

### Step 2: Retune a way in mid-net

If you QSY, click the way in's frequency in the session header, or run **Change frequency…**
from the magic bar or the **Session** menu and pick **which way in** moved. Type the new
frequency in MHz and press `Enter` (the console's keys are in the
[keyboard reference](../reference/keyboard.md)). Only radio ways in with a frequency are
offered; ways with no frequency of their own, such as EchoLink or a DMR talkgroup, cannot be
retuned.

![The magic bar reading Change frequency, HF 3.940 MHz, with 3.945 typed and the result 3.945 MHz selected](../assets/screenshots/start-and-close-a-session-step-2.png)

The change propagates to every connected viewer within about two seconds, and it moves that one
way in and no other. It does not edit the net definition.

An owner or anyone with the NCS role can retune. Anyone else gets HTTP 403 and no event is recorded.

### Step 3: Close the session

Run **Close net…** from the magic bar or the **Session** menu, or choose **Close net** on the
strip when a round is complete. NetRoll asks "Close the net?" once; confirm with **Close net**.
It appends a close event, moves the session to `closed`, and stops accepting changes.

![The Close the net? confirmation under the magic bar, with Close net and Cancel](../assets/screenshots/start-and-close-a-session-step-3.png)

The on-screen summary renders from the folded event log, so it reflects the session exactly as
it ran.

When the net closes, focus moves to the summary's heading, **Net closed:** and the net's title,
so a screen reader reads where you are. That happens on every console watching the net, however
it closed. Under the heading, a line says who closed it and when, in UTC: "Closed by" and a
callsign, "Closed automatically" when NetRoll closed an abandoned net, or just "Closed at" when
the closing operator can no longer be named.

If the net closed while you had something unsent and this console did not close it (another
operator, your other console, or the automatic close), the summary says what was lost: **Not saved:** and the text you had typed in the magic bar, or your net note draft. Copy it
from there if you still need it.

## Verify

After close, the session shows its summary, and the roster is frozen — attempting a check-in or
an edit is refused. The session no longer appears in the directory's **On the air** section.

![The closed summary: Net closed: Friday Night ARES Check, Closed by N1CCK with the UTC time, NCS N1CCK, counts, duration, and Download CSV and Download ADIF](../assets/screenshots/start-and-close-a-session-verify.png)

## If you drop out

You don't have to close a session for it to end cleanly. If net control's heartbeat stops, the
session pauses rather than ending, another qualified operator can take control, and an
abandoned session auto-closes after 15 minutes. See
[hand off net control](hand-off-net-control.md) and the
[session lifecycle](session-lifecycle.md).

## Related guides

- [Log check-ins](log-check-ins.md)
- [Export a log](export-a-log.md)
- [Configure delivery](../nets/configure-delivery.md) — what gets sent on close
- [Session lifecycle](session-lifecycle.md)
