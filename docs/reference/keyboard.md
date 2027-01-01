---
title: "Keyboard"
description: "Every key NetRoll answers to: the net control console's strip, magic bar and roster, and the directory's results, with the role each key needs."
docType: "reference"
audience: ["operator", "participant"]
lastVerified: "2026-12-07"
---

# Keyboard

Every key NetRoll answers to, on the two surfaces that have keys: the console you run a net
from, and the directory you find one in. Each surface also shows its keys in a small legend, and
every button with a key names it to screen readers. Dialogs and the groups of choices in the
magic bar follow the standard keys: `Esc` closes a dialog, and the arrow keys move between the
choices in a group.

## The Keyboard shortcuts setting

`/` and `n` act from anywhere on the page, so they can get in the way of speech input or a
screen reader. The **Keyboard shortcuts** checkbox turns those two off. It is in the keys legend
on the console and on the directory, and in the console's **Session** menu. It is on by default
and saved in the browser you set it in, so it does not follow your account to another browser or
device.

Every other key on this page acts only where focus already is, so the setting leaves it alone.

## The console

The console's keys need the role named against them; a key your role cannot use does nothing,
and the legend leaves it out. The console's keys work while the net is live and the connection
reads **Live**: while it is catching up or out of sync, the strip's buttons do nothing, and while
it is out of sync the magic bar checks nobody in and runs no action that writes. While the net is
paused, the roster still moves but opens and sets nothing, the magic bar checks nobody in, and
the strip's one button is **Take control**, for a Logger and above.

The letter keys, `/` and `Backspace` never fire while you are typing in a field, while a dialog
or a menu is open, or while Ctrl, Alt or Meta is held. The only keys defined with a modifier are
the ones the tables below show with one: `Ctrl+Home`, `Ctrl+End`, `Alt+↑` and `Alt+↓`.

A key that acts (`Enter`, `Space`, `x`, `t`, `p`, `Backspace`, `w`, `Alt+↑`, `Alt+↓`) acts once
however long you hold it. So do `/` and `n`: held, they focus the magic bar once and type nothing
into it. The keys that move focus repeat while held.

### Anywhere on the console

| Key | What it does | Role |
|---|---|---|
| `/` | Focus the magic bar. Ignored while text is selected. | Relay and above |
| `n` | The same as `/`. | Relay and above |

Nothing has focus when the console opens: press `/` or `n` to start checking stations in.

### The now-working strip

The strip's buttons are one toolbar: `Tab` reaches it once, and the arrow keys move inside it.
For the NCS, focus starts on the primary button (**Heard, next** while a station is working). A
Logger has no primary button and starts on the report.

The strip has buttons only for a role that can use one. A Relay has none. A Logger has them only
while a station is working, or **Take control** while the net is paused. With no buttons, `Tab`
goes straight to the magic bar.

The letter keys and `Backspace` below act while focus is on any of the strip's buttons.

| Key | What it does | Role |
|---|---|---|
| `Enter`, `Space` | Press the focused button. On **Heard, next**, the working station is marked worked and the next station becomes working. | Logger and above, for the buttons the role has |
| `←` `→` | Previous or next button. | Logger and above |
| `Home`, `End` | First or last button. | Logger and above |
| `x` | **No answer**: record no answer for the working station; the next station becomes working. | NCS |
| `t` | **Traffic**: open the traffic count for the working station. | Logger and above |
| `p` | **Precedence**: open the precedence choice for the working station. | Logger and above |
| `Backspace` | **Back to** and a callsign: undo the last **Heard, next** or **No answer**. Each press goes one further back. | NCS |

`Backspace` is ignored for a moment after focus arrives on the strip from a field, by `Esc` or
`Tab`, so a key you meant for the field does not undo a station. Press it again.

In an open chooser, `Enter` sets the value and `Esc` closes it; either way focus returns to the
strip. In the precedence and staying choosers, `↑` and `↓` move between the choices. The traffic
count takes a whole number from 0 to 999 and ignores anything else, and an empty report clears
the report. `Tab` closes a chooser without setting anything.

### The magic bar

| Key | What it does | Role |
|---|---|---|
| `↓` | Open the results, then move down them. | Relay and above |
| `↑` | Move up the results. | Relay and above |
| `Enter` | Run the selected result: check the callsign in, go to it, or take the next step of an action. Once you type, the top result is selected until the arrows choose another. With nothing typed at the top level, nothing is selected and `Enter` does nothing until `↓` opens the results and chooses one. Inside an action's step the first choice is already selected, so `Enter` takes it. **Go to** moves focus to the station's row, or to the now-working strip for the working station, which has no row. | Relay and above |
| `Tab` | While **Check in** is selected, step through the optional fields on the same line: Report, Staying, Way in (and its **Another way in** box once you choose **Other…**), Relayed by. A phone has no fields. `Enter` in any of them checks the station in. With any other result, `Tab` leaves the bar. | Relay and above (a Relay has no Report) |
| `Esc` | Step back, one thing per press: cancel a **Close the net?** question, then close the results, then drop the last step of an action. Past an action's first step the whole action is dropped and focus returns to where you started it (the bar, the **Session** button, a row's move handle, or the frequency control). Otherwise move focus to the strip's buttons, keeping what you typed. When the strip has no buttons for you, focus stays in the bar. `Esc` in an optional field does the same as in the bar. | Relay and above |

### The roster

The roster is a grid: `Tab` reaches it once, on the cell you last left (the callsign of the
current row to begin with), and the arrow keys move from there.

| Key | What it does | Role |
|---|---|---|
| `↑` `↓` | Previous or next row, in the same column. | Relay and above |
| `←` `→` | Previous or next cell in the row. | Relay and above |
| `Home`, `End` | First or last cell in the row. | Relay and above |
| `Ctrl+Home`, `Ctrl+End` | First or last row. | Relay and above |
| `Enter` | Open the station's check-in to edit it. Not on a check-in the server has yet to confirm. | Logger and above; a Relay on a check-in it logged itself, in the short version, except while the net is paused |
| `Enter` or `Space` on the **Worked** row | Show or hide the worked stations. | Relay and above |
| `w` | Set the row's station working: it moves to the strip. Not on a check-in the server has yet to confirm. | NCS |
| `Alt+↑`, `Alt+↓` | Move the row one place up or down within its group. Focus stays on the moved row. | NCS |
| `Enter` or `Space` on a row's move handle | Open **Move station…** for that row. | NCS |
| `Esc` while dragging a row | Cancel the drag; the row stays where it was. | NCS |

### The Session menu

The **Session** button in the console header opens a menu of the same actions the magic bar
runs, plus the **Keyboard shortcuts** and **Roster announcements** settings, for a Relay and
above while the net is live.

| Key | What it does |
|---|---|
| `Enter`, `Space` or `↓` on **Session** | Open the menu on its first item. |
| `↑` on **Session** | Open the menu on its last item. |
| `↑` `↓` | Previous or next item, wrapping at the ends. |
| `Home`, `End` | First or last item. |
| A letter | The next item that starts with it. |
| `Enter` | Run the item, or tick or untick it, and close the menu. |
| `Space` | The same, except that on an item you tick the menu stays open. |
| `Esc` | Close the menu; focus returns to **Session**. |
| `Tab` | Close the menu and move on from **Session**. |

## The directory

The directory's results are one grid across all its sections: `Tab` goes from the filters into
the current net and then on, never net by net.

| Key | What it does | Where |
|---|---|---|
| `/` | Focus Search. Ignored while text is selected. Off with the Keyboard shortcuts setting. | Anywhere on the page |
| `↓` or `j` | Next net, across sections. | In the results |
| `↑` or `k` | Previous net, across sections. | In the results |
| `→` | The net's favorite star. | In the results, signed in |
| `←` | The net's title. | In the results |
| `Home`, `End` | The net's title, or its star. | In the results |
| `Ctrl+Home`, `Ctrl+End` | The first or last net in the results. | In the results |
| `Enter` | Open the net, or toggle its favorite when the star has focus. | In the results |
| `f` | Toggle the focused net's favorite. Signed out, it says to sign in and does nothing else. | In the results |

A letter means the same thing everywhere it is used, so `w` (set working) has no meaning on the
directory, and `x`, `t`, `p` and `Backspace` act only in the console.

## Related pages

- [Work the roster](../live-sessions/work-the-roster.md)
- [Log check-ins](../live-sessions/log-check-ins.md)
- [Join a net](../getting-started/join-a-net.md)
- [Roles and permissions](roles-and-permissions.md)
