---
title: "Log check-ins"
description: "Check stations into a live NetRoll session from the magic bar, record mode-shaped signal reports, staying status, the way in and who relayed each station, and correct check-ins in the edit dialog."
docType: "howto"
audience: ["operator"]
lastVerified: "2026-12-03"
---

# Log check-ins

Check stations in as they call, and capture the full record for each one. The magic bar is built
for keeping up with a pileup while you are also working a radio: a routine check-in is a callsign
and `Enter`.

## Prerequisites

- A [live session](start-and-close-a-session.md).
- The Owner, NCS, Logger or Relay role on that session. A Relay checks stations in but sets no signal
  report; see [grant roles and relays](grant-roles-and-relays.md).

## Steps

### Step 1: Go to the magic bar

The magic bar sits under the now-working strip, always visible: the field labelled **Check in or
run an action**. Nothing has focus when the console opens. Press `/` or `n` from anywhere on the
console to put focus there, or click it.

![The now-working strip above the magic bar, with focus in the bar](../assets/screenshots/log-check-ins-step-1.png)

The same field checks stations in and runs every other console action your role allows; see
[work the roster](work-the-roster.md). Every key is listed in the
[keyboard reference](../reference/keyboard.md).

### Step 2: Type the callsign and press Enter

Type a callsign. The top result reads **Check in** and the callsign; press `Enter` and the
station is checked in. The bar clears at once and keeps focus, so you can type the next callsign
straight away.

![The magic bar with KD0XXX typed and the top result Check in KD0XXX (no callbook match) selected](../assets/screenshots/log-check-ins-step-2.png)

Your own check-in shows as pending until the server confirms it. Other viewers only ever see
confirmed check-ins, never your pending ones.

**If the callsign is already on the roster**, the top result is **Go to** instead, and `Enter`
moves focus to that station's row. The working station has no row, so for it focus moves to the
now-working strip instead. If the station left the roster just as you pressed `Enter`, the bar
keeps what you typed, offers **Check in** again and says the station is no longer on the
roster. To check the same
station in a second time on purpose — a deliberate re-check — press `↓` to select **Check in**
and then `Enter`. The new check-in stands on its own, with its own report, traffic and notes.

### Step 3: Add the optional details on the same line

While **Check in** is selected, `Tab` steps through the optional fields beside the bar:
**Report** › **Staying** › **Way in** › **Relayed by**. `Enter` in any of them checks the station
in. On a phone the fields are not shown and the **Check in** button checks the callsign in.

On a phone, when the check-in is confirmed, a **Details** button appears beside the confirmation
line. For
the NCS or a Logger it opens the [edit dialog](#step-7-correct-a-check-in-in-the-edit-dialog)
on that check-in, so you can add the report and the rest. For a Relay it opens a shorter
version with only **Came in on**, **Relayed by** and **Staying**. The button stays only while
that confirmation is the bar's latest line, and it stands aside while a **Close the net?**
question is up. A Relay can open the same short version later from the roster, on any screen,
by pressing `Enter` on or clicking a check-in it logged itself, except while the net is paused.

![The magic bar's optional fields beside the callsign: Report with 57 typed, Staying, Way in and Relayed by](../assets/screenshots/log-check-ins-step-3.png)

![The phone layout after a check-in: KF0XXX checked in, 10 on the roster, with the Details button beside the confirmation and the Check in button under the bar](../assets/screenshots/log-check-ins-step-3-phone.png){ width="328" }

After every check-in, Report empties and Staying goes back to **Staying**. Way in starts at
your stamp (Step 6). Relayed by starts empty.

### Step 3a: Let the lookup fill the name and location

Once what you typed looks like a callsign, NetRoll looks it up while you type, and the **Check
in** result shows what it found — the name and location, and where the answer came from: from
QRZ, from hamcall, from their profile, or from an earlier check-in. After `Tab` it
stays as a line under the bar. The check-in saves what the result showed.

![The magic bar after Tab on KB0XXX, with the line Check in KB0XXX, Morgan, Bristol, CT, from their profile under the fields](../assets/screenshots/log-check-ins-step-3a.png)

The lookup never blocks a check-in. If it fails, finds nothing or is still running, the result
says so and `Enter` checks the station in without it. When the answer arrives after you saved,
NetRoll fills the check-in's name, location and grid where they are still empty. It never
overwrites a value someone typed or corrected, and it leaves the check-in alone if its callsign
was corrected in the meantime.

The lookup draws on three sources: the station's NetRoll profile, the net's memory of stations
that have checked in before, and the callbook. Profile values win. See
[connect QRZ](../account/connect-qrz.md) to use your own QRZ credentials for the callbook.

To fix a name, location or grid afterwards, open the check-in (Step 7), or type **Correct a
field…** in the bar.

### Step 4: Record the signal report

The report input is shaped by the session's mode, and it's always optional:

| Mode | Report format |
|------|---------------|
| Phone | RS |
| CW | RST |
| Digital | dB SNR |
| FM / repeater | Qualitative, or none |

![The working station's report button open on the strip, with the report 59 ready to edit](../assets/screenshots/log-check-ins-step-4.png)

Type it in the bar's **Report** field (Step 3), or set it on the working station from the
strip's report button, which shows the current report, or a dash while there is none. Signal
reports are for the NCS and Loggers: a Relay has no Report
field, and a participant attempting to set one is refused by the server.

### Step 5: Set the staying status

Mark each station as **staying for comments** or **in and out**.

![Roster rows showing Staying with a tick and In & out with a dash beside each station](../assets/screenshots/log-check-ins-step-5.png)

| Status | What it changes |
|--------|-----------------|
| Staying for comments | A label for you: the station wants to come back for comments. It tells you who's still waiting when you come back around. |
| In and out | A label for you: the station is logged and done. |

The status does not change the call order: every round calls every station on the roster,
whatever its status.

The roster shows the status with a colour, an icon, and a label together — never colour alone.
Both values reach the [CSV export](export-a-log.md); it's part of the record of how the net ran,
not just a live-view convenience.

A participant can set this on their own entry. Everything else on a check-in is staff-only.

### Step 6: Record which way in the station arrived on

A net can be reachable several ways at once — an HF frequency, a repeater, an EchoLink node, a
DMR talkgroup. NetRoll records which one each station actually came in on, and it does it
without a dropdown per station.

![The magic bar running Take check-ins on, offering HF 3.950 MHz, Repeater 146.940 MHz and None](../assets/screenshots/log-check-ins-step-6.png)

**Set the stamp once per block.** Run **Take check-ins on…** from the magic bar or the
**Session** menu and pick the way in you are working, or **None**. Every check-in you make after
that records it. The session header always says what is in force — "Taking check-ins on" and
the way in, or "Not stamped — records no way in" — so you never have to remember what you set.

**Override for one station.** The bar's **Way in** field starts at the stamp. When a station
arrives another way, `Tab` to Way in and choose it before you press `Enter`. It applies to that
check-in only — the next station is back on the stamp with no second action.

**Type a way in the net doesn't list.** Choose **Other…** and type it — "Bob's hotspot", "phone
patch". Up to 64 characters, one line. It's recorded against that check-in and nothing else: it
does not add a connection to the net, and the owner's connection list stays theirs.

**Nothing is recorded until you say so.** Before you set a stamp, check-ins carry no way in at
all, and every surface says so rather than guessing. NetRoll never fills this in for you, not
even on a net with a single connection — "came in on HF" and "not recorded, on a net that only
has HF" are different facts, and only the second stays true if the owner later adds another way
in. In a [CSV export](export-a-log.md) the way-in cell stays empty for those check-ins; an ADIF
export is the one place NetRoll fills the gap, describing the QSO with the net's own connection
because the format has nowhere to say "unrecorded".

The stamp is yours alone and lives only in this browser tab: a second operator logging the same
net sets their own, and reloading the page clears yours back to nothing recorded. That is
deliberate — a restored stamp whose age you can't see is how a whole block of check-ins ends up
claiming the wrong band.

You can also set or correct the way in later, in the edit dialog's **Came in on** field
(Step 7).

### Step 6a: Record who relayed the station

When a station checks in through a relay — another operator hears them, you don't, and that
operator passes their traffic along — put the **relaying station's callsign** in the bar's
**Relayed by** field.

![The header reading Taking check-ins on HF 3.950 MHz, and the magic bar with KE0XXX typed, Way in on HF and KA0XXX in Relayed by](../assets/screenshots/log-check-ins-step-6a.png)

**It is a different question from the way in, and NetRoll keeps them apart on purpose.** The way
in records *how* the traffic travelled; Relayed by records *who passed it*. A station can have
both ("came in on the repeater, relayed by W1ABC"), either, or neither, and correcting one never
disturbs the other.

**The relaying station does not need a NetRoll account.** It is a callsign you type, not a person
you pick from a list — usually someone who is simply on the air. NetRoll normalises what you type
the same way it normalises a check-in callsign. If what you typed is not shaped like a callsign,
the station is not checked in yet: focus moves to **Relayed by**, the bar says why, and
everything you typed stays. Correct the field or clear it, then press `Enter` again. The phone
layout has no Relayed by field, so a check-in from a phone never sends one; set it afterwards
with **Details**.

**It is also not the Relay role.** Granting someone the [Relay role](grant-roles-and-relays.md)
lets *them log check-ins on this session*. This field records *which station passed one entry's
traffic*. You can record it whatever your own role, as long as you can log or edit the check-in;
and an operator holding the Relay role logs plenty of check-ins that nobody relayed.

**Nothing sticks between stations.** Unlike the way-in stamp, this field clears after every
check-in. Each relayed station was relayed by whoever happened to hear it, so carrying the last
callsign forward would put a confidently wrong one on the next check-in — worse than leaving it
blank.

The relaying station is **not** shown on the public page. It names a third party who never
checked in, so it stays on the operator console, the CSV export and the on-close webhook.

You can set or correct it later in the edit dialog's **Relayed by** field (Step 7).

### Step 7: Correct a check-in in the edit dialog

Move to the station's row in the roster and press `Enter`, or type **Correct a field…** in the
magic bar, pick the station and the field, and the **Edit check-in** dialog opens at that field.
It holds every field you can correct: callsign, name, location, grid, the way in (**Came in
on**), **Relayed by**, the signal report, staying status, precedence, traffic, and the two
per-station notes. **Save** keeps your changes; `Esc` cancels, and focus returns to where you
opened it from. Correcting a check-in needs the Logger role or above, with one exception: a
Relay may set only **Came in on**, **Relayed by** and **Staying**, and only on a check-in it
logged itself, from **Details** on a phone or from that check-in's row in the roster, except
while the net is paused (Step 3).

For a check-in an operator logged, the dialog names them on a **Logged by** line. A
self check-in has none. The name is the logging operator's callsign as it was when they logged
the station, and it stays after their account is deleted.

![The Edit check-in dialog for KE0XXX, headed Logged by N1CCK: callsign, name, location, grid, Came in on, Relayed by KA0XXX, report, staying, precedence, traffic, both notes, Remove, Cancel and Save, and Remove under NCS moderation](../assets/screenshots/log-check-ins-step-7.png)

While the dialog is open, other operators see **editing** in the row's State column, with your
callsign in its tooltip, and cannot edit the check-in until you close it.

The notes are two separate fields. **Staff note (operators only)** is private to your logging
team. **Public note (everyone watching)** appears on the roster row for every viewer of the live
page, including someone with no account. Notes written before the split are all staff notes —
nothing you had already written became public. See
[Capture notes](work-the-roster.md#step-6-capture-notes).

Changing a field annotates the prior value on the row, so a correction reads as
"Correcting grid: FN25 (was FN35)" rather than silently overwriting history.

**Remove** in the dialog takes out a mistaken check-in, as does **Remove check-in…** in the magic
bar. That is a logging correction; removing or blocking a disruptive station is moderation, an
NCS act — see [moderate a session](moderate-a-session.md).

### Step 8: Set precedence when it matters

On a traffic or emergency net, set each check-in's precedence, with an optional traffic
count. For the working station, press `p` (precedence) or `t` (traffic) on the strip; for any
station, use **Set precedence…** or **Add traffic…** in the magic bar, or the edit dialog.

![The strip's Precedence chooser open on the working station, offering Routine, Priority and Emergency](../assets/screenshots/log-check-ins-step-8.png)

| Precedence | What it changes |
|------------|-----------------|
| **Emergency** | Red chip. Called next before anyone else, and first when you reorder by precedence. |
| **Priority** | Amber chip. Called before Routine unless you have arranged the roster; between Emergency and Routine when you reorder by precedence. |
| **Routine** | Neutral chip. The default; last when you reorder by precedence. |

Setting precedence does **not** move rows on its own — it labels the check-in. It does change
who is called next: an Emergency check-in is next before anyone else, and unless you have
arranged the roster, Priority comes before Routine. To put the rows themselves in precedence
order, use **Reorder by precedence**; see [work the roster](work-the-roster.md). Within a tier,
check-in order is preserved, so nobody loses their place.

Precedence and traffic are for the NCS and Loggers, and both land in the
[export](export-a-log.md). On a routine net you can ignore this entirely.

## Verify

Each check-in you logged shows a **Staff-entered** source badge, and the [CSV
export](export-a-log.md) records which operator entered it. Stations that checked themselves in
show a **Self** badge instead.

![Roster rows with Staff-entered source badges and KB0XXX with a Self badge](../assets/screenshots/log-check-ins-verify.png)

Open the session in a second window. Every entry appears there in the same order, within about
two seconds of you checking it in.

## Logging stations without accounts

Log any callsign, whether or not it belongs to a NetRoll account. The entry is created and sits
in the roster alongside registered users.

## Troubleshooting

**A row's State says editing.** Another operator holds the soft lock on that check-in; the State
cell's tooltip names them. The lock lasts as long as they keep the entry open. It is released at
once if they close it or their page disconnects, and within about 15 seconds if their connection
goes silent.

**Your edit was rejected with a conflict.** Two operators committed against the same version.
NetRoll rejects the stale write rather than losing an edit; re-open the entry to see the current
server state and re-apply your change.

## Related guides

- [Work the roster](work-the-roster.md)
- [Grant roles and relays](grant-roles-and-relays.md)
- [Moderate a session](moderate-a-session.md)
- [Roles and permissions](../reference/roles-and-permissions.md)
