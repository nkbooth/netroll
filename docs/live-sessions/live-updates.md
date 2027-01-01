---
title: "Live updates"
description: "How NetRoll keeps every viewer of a session in sync — the append-only event log, the WebSocket snapshot-plus-delta stream, reconnect and resume, and the connection statuses."
docType: "concept"
audience: ["operator", "participant", "contributor"]
lastVerified: "2027-01-01"
---

# Live updates

Every viewer of a NetRoll session sees the same roster, in the same order, without refreshing.
This page explains the mechanism behind that — useful if you're wondering what "catching up"
means on your screen, or if you're building something against the stream.

## How it works

Everything that happens in a session is appended to an ordered event log in Postgres. Each event
carries a per-session sequence number, `seq`, assigned inside the write transaction with no gaps
and no duplicates. The log is the single source of truth: live state, reconnect, the summary,
and the exports are all *folded* from it.

```mermaid
sequenceDiagram
    participant O as Operator
    participant S as Server
    participant P as Postgres
    participant V as Viewer
    O->>S: add check-in
    S->>P: append event (seq assigned in txn)
    P-->>S: committed
    S-->>O: confirmed (echoes clientEventId)
    S-->>V: delta event (seq order)
    Note over V: fold(state, event) → new roster
```

A client connecting fresh receives a **snapshot** — the folded state plus the latest `seq` —
then live **deltas** in `seq` order. A client reconnecting sends the last `seq` it saw and gets
exactly the events after it, then rejoins the live stream. No gaps, no duplicates.

Applying the same event twice never duplicates a roster entry, and the server adds a check-in once
per client event id. Typing a callsign again is a new check-in, so look at the roster first.

## Key terms

| Term | Definition |
|------|-----------|
| Event | One recorded fact, named `noun.verb` in the past tense — `checkin.added`, `frequency.changed`, `session.closed`. |
| `seq` | The per-session monotonic sequence number. Also the client's resume cursor. |
| Fold | Applying events in order to derive current state. Deterministic. |
| Snapshot | The folded state plus latest `seq`, sent once on a fresh connect. |
| Delta | A single event pushed to connected clients as it's appended. |
| Optimistic write | The originating client's own pending entry, shown before the server confirms it. |

## What the connection statuses mean

The connection pill always shows a colour, an icon, and a label together — never colour alone.

| Status | What it means |
|--------|---------------|
| Live | Connected and current. |
| Catching up | The connection dropped. The page is reconnecting and fetching the events it missed. The banner reads "Reconnecting — catching up…". |
| Out of sync | Lost the server. The banner reads "Lost the server. Showing the last known roster." and offers **Resync**. |
| Paused | Not a connection problem. Net control's heartbeat stopped; see [session lifecycle](session-lifecycle.md). |

If you have reduced motion enabled, the live-dot pulse is disabled and status changes apply
instantly — the colour, icon, and label still switch.

When the server restarts, for an upgrade for example, it closes every live connection with a "going
away" code before it stops. Your page shows **Catching up** and reconnects to the server that
replaces it, with nothing missed. A net that was live shows **Paused** after the restart, because
the new server has not heard from net control yet. It resumes by itself within about 30 seconds of
net control's console reconnecting. If the new server is not answering within about fifteen to
thirty seconds, the page stops retrying and shows **Out of sync**; press **Resync** once it is back.

## What a screen reader hears

Two things interrupt whatever a screen reader is saying, on the console of anyone who can log
check-ins:

- **Another operator changed a station to Emergency**: "W1ABC now Emergency." Several at once are
  said in one sentence. A change made under your own account, from any console, is not said.
- **The connection went out of sync**: "Lost the server. Showing the last known roster." The
  participant page says this too.

Changes that arrive within a second are said together, and two alerts are a few seconds apart,
so none is cut off. A lost connection that comes back before its alert is due is not said at
all. **Catching up** and **Live again** are said politely, when the reader is next
quiet. None of this follows the **Roster announcements** setting in the **Session** menu, which
governs only what is said about the roster itself.

## Why you see your own entry before anyone else does

The client that added a check-in tags it with a client event id and shows it immediately as
*pending*. When the server echoes that id back in the authoritative event, the pending entry
reconciles into the confirmed one.

Other viewers render authoritative events only. Nobody ever sees another client's unconfirmed
write, so the roster everyone else is reading is always the roster the server agrees with.

## Limits and considerations

**Postgres is the ordering authority.** The server tells connected pages about each event from
memory, after the event is committed. A page that misses one reads it again from Postgres, so
nothing depends on the live message arriving.

**The propagation target is about two seconds.** Measured from the server's commit to its
WebSocket send, at the 95th percentile. It excludes the network and how long your device takes to
paint.

**Read access needs no account.** An account-less client gets its own read-only stream of the
same events, without operator-only details such as signal reports and staff notes.

## Related tasks

- [Join a net](../getting-started/join-a-net.md)
- [Session lifecycle](session-lifecycle.md)
- [WebSocket protocol](../reference/websocket-protocol.md) — the wire format, for integrators
- [Troubleshooting live sessions](../troubleshooting/live-sessions.md)
