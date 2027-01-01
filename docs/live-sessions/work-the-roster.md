---
title: "Work the roster"
description: "Run a NetRoll roll call from the now-working strip: set the working station, mark each one heard or no answer, run rounds, arrange the call order, sink worked stations, and keep notes."
docType: "howto"
audience: ["operator"]
lastVerified: "2027-01-01"
---

# Work the roster

Show everyone which station you are working right now, and run rounds through the roster taking
comments and traffic. The working station is what turns a list of check-ins into a net people
can follow.

The console has two places to work from: the **now-working strip** at the top, which holds the
station you are working and your decisions about it, and the **magic bar** under it. The roster
below is a grid you can run from the keyboard. Every key is in the
[keyboard reference](../reference/keyboard.md).

## Prerequisites

- A [live session](start-and-close-a-session.md) with check-ins on it.
- The NCS role on that session. A Logger sees the strip too, and can set the working station's
  report, staying status, traffic and precedence, but not move the roll call on.

## Steps

### Step 1: Set the first station working

With nobody working, the strip offers **Start with** and the station that is next. Press `Enter`
on it (or click it) and that station becomes the working station.

![The strip offering Start with K0XXX, and K0XXX's roster row tagged next](../assets/screenshots/work-the-roster-step-1.png)

To work a different station, move to its row in the roster and press `w`, or type **Set
working…** in the magic bar and pick the station.

The working station leaves the roster and sits in the strip, labelled **Working now**, with its
name, location and grid, its report, staying status and precedence, any traffic, and **next:**
with the station that comes after it. In the roster, that next station's row carries a **next**
tag. At most one station is working at a time. Every viewer of the public page — including
account-less ones — sees it move live: a coral left bar and a wash across the row.

### Step 2: Mark the station and move on

When you have finished with the working station, decide on the strip:

| Button | Key | What it does |
|---|---|---|
| **Heard, next** | `Enter`, with focus on it | Marks the station worked; the next station becomes working. |
| **No answer** | `x` | Records no answer; the next station becomes working. |
| **Back to** and a callsign | `Backspace` | Undoes the last **Heard, next** or **No answer**. Each press goes one further back. |

![The strip working K0XXX, with focus on Heard, next beside No answer, Traffic, Precedence and Back, and next: W0XXX](../assets/screenshots/work-the-roster-step-2.png)

The keys act while focus is on the strip's buttons. With focus on **Heard, next**, a routine
round is `Enter`, `Enter`, `Enter`, and a line in the strip confirms each decision. In the magic
bar, `Enter` runs the selected result: the top one once you have typed something, unless you
chose another with the arrows. With nothing typed it does nothing until `↓` chooses a result,
except inside an action's step, where the first choice is already selected. `Esc` in the bar
steps back one thing per press: it closes the results, then an action's steps, and then moves
focus to the strip.

The strip also holds the working station's report and staying status, each a button showing the
current value (a dash while there is no report), and **Traffic** (`t`) and **Precedence** (`p`).
Each opens a small chooser beside its button; `Enter` sets the value and `Esc` closes it. The
traffic count takes a whole number from 0 to 999.

In the roster, the **State** column shows what happened to each station: **worked** with a tick,
or **no answer**. The roster heading counts stations, worked and no answer. A station that did
not answer is offered once more at the end of the round, after everyone else.

### Step 3: Run the next round

When every station has been called, the strip says **Round 1 complete** and offers **Start round
2**, **Close net** and **Back**. Start the next round to take comments and traffic. Rounds are
repeatable as many times as the net needs, and the notes you took are never lost when you come
back around.

![The strip reading Round 1 complete, with Start round 2 focused, Close net, and Back to W0XXX](../assets/screenshots/work-the-roster-step-3.png)

**Back** undoes only your own **Heard, next** and **No answer** since the console loaded. Starting
a round, setting a station working by hand, or another operator moving the roll call on leaves it
nothing to undo.

### Step 4: Sink worked stations out of the way

On a long net, most of the roster is people you have already worked. Tick **Sink worked
stations** in the **Session** menu (or type it in the magic bar) and every station you finish
drops below the ones still waiting — automatically, as you work them. You only turn it on once;
it stays on for the rest of the session, for everyone watching, and for whoever takes over net
control from you.

![The Session menu open, with Sink worked stations among its items](../assets/screenshots/work-the-roster-step-4.png)

The upper group keeps its order, and sinking never changes who is called next (see
[What participants see](#what-participants-see)). On the public page, the station you are
working stays in the upper group, even on a second round when you come back to someone you have
already worked. If you also order by precedence (Step 5), precedence applies **within** each
group — an emergency you have already worked does not jump back above the stations still
waiting.

The worked group collapses to a count — "Worked 7". Click it, or move to it and press `Enter`,
to show the stations inside; showing and hiding them is yours alone and changes nothing for
anyone else.

Unticking it (**Show call order** in the magic bar does the same) puts every station
back in the call order. Sinking never changes that order, so a new round starts in it too.

### Step 5: Arrange the call order

The roster starts in check-in order. To call stations in a different order, move them:

![The magic bar running Move station for KF0XXX, offering To top, To bottom, Before and After](../assets/screenshots/work-the-roster-step-5.png)

- **One place at a time:** on a row, `Alt+↑` or `Alt+↓`. Focus stays on the row you moved.
- **By pointer:** drag the handle in the row's **#** cell.
- **To a place:** **Move station…** in the magic bar or the **Session** menu, or `Enter` on a
  row's handle. Pick the station, then **To top**, **To bottom**, **Before…** or **After…** and
  the station it goes beside.

A station moves only within its own group: with **Sink worked stations** on, a waiting station
stays among the waiting and a worked one among the worked. Once you have moved a station, the
roster heading says **arranged**. The next station then follows your order, with an Emergency
check-in still called first.

To call stations by precedence instead, use **Reorder by precedence** (magic bar or **Session**
menu): Emergency, then Priority, then Routine, keeping check-in order within each tier. It
clears your arrangement, and the strip's confirmation line says so.

Arranging, reordering and sinking need the NCS role, and every viewer sees the result.

### Step 6: Capture notes

Record **per-station notes** on an individual check-in in its
[edit dialog](log-check-ins.md#step-7-correct-a-check-in-in-the-edit-dialog), and a **net note**
on the session as a whole with **Net note…** in the magic bar or the **Session** menu.

![The Net note dialog, for operators only, with a note typed and Save note and Cancel](../assets/screenshots/work-the-roster-step-6.png)

A per-station entry has **two** note fields, and the difference matters:

- **Staff note (operators only)** — private to your logging team. It never appears on the live
  page, signed in or not, and never on the public stream.
- **Public note (everyone watching)** — shown on the roster row to every viewer, including
  someone with no account. Write it for the people following the net.

**Notes you wrote before the two fields existed are all staff notes.** Nothing you had already
written became public, and nothing was cleared — the field you have always typed into is the
private one, and it is now labelled that way. The public note starts empty on every entry.

The **net note** is a separate field again. It is for the NCS and Loggers, and it stays on the
console: no public page shows it, and it is not part of the [exports](export-a-log.md) or the
delivery that follows a close. Both per-station notes are in the CSV export; the ADIF export
carries the staff note.

## Verify

Open the net's public page in a second window, signed out. Its address is this console's address
with `/live/` in place of `/net-sessions/`. The working station sits on the
same station your strip shows, and moves within about two seconds when you move on.

![The public roster with the working station KA0XXX highlighted by a coral bar and the worked stations K0XXX and N0XXX moved to the bottom](../assets/screenshots/work-the-roster-verify.png)

With **Sink worked stations** on, that second window shows the same order you see: the stations
worked this round sit below the ones still waiting. Mark a station worked and watch it drop
there too, without a reload; a station that checks in afterwards lands above the worked group.
Whether the worked group is shown or hidden is per viewer.

## What participants see

A participant whose entry is next up sees the your-turn indicator on their own row — a cyan left
bar, a **You** chip, and "You're next up". NetRoll decides which station that is, the same way
for every viewer: an Emergency check-in first; then, if you arranged the roster, the next station
in your order, otherwise Priority before Routine; each in roster order, and only stations not yet
called this round. A station skipped above the working one still comes first. A station that did
not answer is offered once more at the end of the round, after everyone else. **Sink worked
stations** never changes who is next; it only moves worked rows out of the way. Account-less
viewers see the working-station highlight and each station's place in the list.

Everyone watching — signed in or not — also sees, per station: the **staying status**, the
**precedence**, the **traffic count**, and the **public note**. That is the same set on the
operator console, on the live page with an account, and on the live page with none. Someone
following a traffic net can now see which station is holding emergency traffic rather than only
where it sits in the order.

They do **not** see the signal report, the operator's name, location or grid, corrections, who
logged the entry, or the staff note. Watching is still read-only. The one exception is your
own check-in: if you checked yourself in, you can change your staying status or check out.

## Related guides

- [Log check-ins](log-check-ins.md)
- [Hand off net control](hand-off-net-control.md)
- [Export a log](export-a-log.md)
- [Keyboard](../reference/keyboard.md)
- [Live updates](live-updates.md) — why viewers see the working station move without refreshing
