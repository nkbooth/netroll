---
title: "WebSocket protocol"
description: "NetRoll's session WebSocket wire format — the snapshot and delta frames, the since-seq resume cursor, event kinds, and how the public stream is redacted."
docType: "reference"
audience: ["contributor"]
lastVerified: "2027-01-01"
---

# WebSocket protocol

The wire format for NetRoll's live session streams. A client connects, receives either a
snapshot or a replay, then receives deltas in ascending `seq`, each commit's followed by one
`next` frame, for as long as it stays connected.

For why the protocol is shaped this way, see [live updates](../live-sessions/live-updates.md)
and [ARCHITECTURE.md](https://github.com/nkbooth/netroll/blob/main/ARCHITECTURE.md).

## Endpoints

| Path | Access | Stream |
|------|--------|--------|
| `/api/net-sessions/{id}/ws` | Session cookie; `ViewConsole` capability on the session | Full snapshot and deltas, a `next` frame per commit, plus ephemeral lock frames |
| `/api/net-sessions/{id}/live/ws` | None — the session id in the URL is the read capability | Redacted snapshot and deltas, the public `next` frame per commit; never emits lock frames |

Both check the `Origin` header against the instance's `PUBLIC_BASE_URL` before they look up the
session (the authenticated stream checks the sign-in and consent first), as defense in depth against
cross-site WebSocket hijacking. A request with a mismatched origin is refused with HTTP 403. A
missing `Origin` is allowed — non-browser clients don't send one.

Both share a cap on live sockets, a quarter of it reserved for the authenticated endpoint; an
upgrade past it is refused with
`503 /errors/socket-limit` before any socket opens (see the [HTTP API](http-api.md#websocket)).

## Inbound frames

Both streams are read-only. The server ignores every text or binary frame a client sends, and
clients send none. A frame, or a fragmented message, larger than 4 KiB (4096 bytes) ends the
socket; the server judges a frame by its header, without waiting for the payload.

## Connect parameters

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `since` | integer | `0` | The `seq` the client last folded. |

Behaviour depends on the value:

- **`since` absent or `0`** — fresh connect. The server sends one `snapshot` frame first, then
  live deltas. No `next` frame is sent on connect: the snapshot carries `next`.
- **`since` > 0** — resume. No snapshot. The server replays events with `seq` greater than
  `since` in order, then sends one `next` frame computed at the last `seq` it sent, even when
  there was nothing to replay, then continues with live deltas.

A `since` past the session's newest event closes the connection with code `1008`. One that is not
a whole number is refused with `400` before the socket opens.

### Close reasons

| Code | Reason text | When |
|------|-------------|------|
| `1008` | `since exceeds the session's latest sequence` | The resume cursor is beyond the session's newest event. Re-connect without `since`. |
| `1008` | `this net's log predates its connection list and can no longer be opened` | The session was logged before a net could list more than one way to reach it. **Permanent — do not reconnect.** The authenticated stream normally finds this out before the upgrade and answers `410 /errors/unreplayable-log` in problem+json instead. |
| `1008` | `account disabled` | Authenticated stream only. An administrator disabled the account. |
| `1008` | `no longer authorized to view this session` | Authenticated stream only. The account lost its role on the session. |
| `1008` | `session no longer exists` | Authenticated stream only. The session was deleted. |
| `1001` | `server shutting down` | The server is stopping or restarting, for example during a deploy. Reconnect with `since` as for any other close except `1008`; the next process serves the same session. |

Every failure not listed here closes the socket without a reason, and the client recovers by
reconnecting. An inbound frame over the 4 KiB cap is one of them.

## Server frames

Every frame carries a `type` discriminator.

### `snapshot`

Sent exactly once, first, on a fresh connect.

```json
{
  "type": "snapshot",
  "session": { "...": "folded session summary", "latestSeq": 42 }
}
```

The `session` object is byte-shape-identical to the body of
`GET /api/net-sessions/{id}`, including `viewerRole`. The client's resume cursor is
`session.latestSeq`.

The owner snapshot also carries `rollSeq`, the `seq` of the last applied `station.worked-set`,
`station.outcome-set`, `cursor.moved` or `round.started` (0 before any). A console folds it
forward from the deltas exactly as the server does, and sends it back as `expectedRollSeq` on a
roll-call command. Owner stream only.

It carries `orderSeq` and `arranged` beside it, owner stream only. `orderSeq` is the `seq` of the
last `checkin.added` that added a station or `checkin.removed` that removed one, or of the last
`roster.arranged` or `roster.reordered`, identical order included (0 before any); a console folds
it forward and sends it back as `expectedOrderSeq` on an arrangement. `arranged` says whether net control chose the base order.

Both snapshots carry `next`, the check-in net control calls next, or `null` when there is none.
The owner snapshot also carries `roundComplete`, `true` when everyone has been called this round
and nobody is being worked. A client never computes either; see [`next`](#next).

The owner snapshot of a closed session carries `closedBy` and `closedAutomatically` (since
2026-12-06), as the `GET` does: the closing operator's callsign, and whether the presence monitor
closed the net with no operator acting. The `session.closed` delta carries neither, so a console
that sees the close as a delta reads them from `GET /api/net-sessions/{id}`. Owner stream only.

The owner snapshot also carries `activeNcsCallsign` (since 2026-12-07): net control's callsign as
stored when that account took control, at the start or the last hand-off or claim, or `null` when
none was stored. It is not looked up again, so a rename during the net or after it, or the
account's deletion, leaves it as it was, live and on the closed net. A net whose start and
hand-offs all predate the field has `null`. Owner stream only. The deltas that move control carry
it too: the owner `session.started` payload's `ncsCallsign` and the owner `control.handed-off`
payload's `newNcsCallsign`, each omitted when none was stored, so a console folds it from the
stream as it folds the account id.

On the public stream, `session` is the redacted public view instead. Each of its roster entries
carries `version` (since 2026-11-22): the entry's applied-edit count, which a participant's own
staying toggle sends back as `expectedVersion`, and which a public `checkin.updated` or
`checkin.enriched` delta bumps in step with the server.

Under `worked-sink`, while the session is live, the two snapshots list the roster in different
orders beside the same `rosterOrderMode`. The **owner** snapshot lists the base order: check-in
order as changed by net control's arrangement and precedence reorders, and by the sinks a log
recorded before 2026-10-18. The
console folds that order and sinks the stations worked this round itself. The **public**
snapshot lists the order the console shows, with those stations already sunk, because the public
stream carries no outcome to sink them by. Between snapshots, the public `next` frame carries
that same order as `viewOrder` after every commit, and a public client reorders its roster by it.
On a closed session both list the base order.

### `event`

One appended event delta. The event element is flattened into the frame.

```json
{
  "type": "event",
  "seq": 43,
  "kind": "checkin.added",
  "actorId": "0192f3c1-...",
  "at": "2026-07-31T18:04:11Z",
  "payload": { "...": "variant fields, camelCase" }
}
```

| Field | Type | Description |
|-------|------|-------------|
| `seq` | integer | Per-session monotonic sequence number. Ascending, no gaps, no duplicates. |
| `kind` | string | Stable `noun.verb` token. |
| `actorId` | UUID | The account that caused the event. **Omitted**, not null, when absent. Always omitted on the public stream. |
| `at` | string | RFC 3339 UTC timestamp. |
| `payload` | object | The variant's own fields. Byte-identical to the stored event payload. |

The same element is served bare, as array members, by the HTTP catch-up endpoints — so a client
folds one event shape whether a delta arrived over the socket or over HTTP.

### `lock`

An ephemeral soft-lock advisory. It carries **no `seq`**, is never folded into session state,
and updates a separate ephemeral slice of the client store.

```json
{
  "type": "lock",
  "checkInId": "0192f3c1-...",
  "holderCallsign": "KC1ABC",
  "expiresAt": "2026-07-31T18:04:26Z"
}
```

`holderCallsign` and `expiresAt` are both `null` on release, meaning the entry is free.

Emitted on the authenticated stream only. The public stream never emits it.

### `next`

Who net control calls next, as it stood after one commit. Sent once per commit, after that
commit's events, on both streams: every command, whatever its kind, and the presence monitor's
stall, resume and auto-close. A command made of several events, such as an advance that records
an outcome and moves the cursor, sends one frame after the last of them, never one in between.

```json
{ "type": "next", "seq": 57, "next": "0192f3c1-...", "roundComplete": false }
```

```json
{ "type": "next", "seq": 57, "next": "0192f3c1-...", "viewOrder": ["0192f3c1-...", "..."] }
```

The first is the authenticated stream's shape, the second the public stream's.

| Field | Type | Description |
|-------|------|-------------|
| `seq` | integer | The last `seq` of the commit this answers for. |
| `next` | UUID or `null` | The check-in to call next. `null` when the session is not live, the roster is empty, the round is complete, or the station being worked is the only one left. |
| `roundComplete` | boolean | Authenticated stream only. Everyone has been called this round and nobody is being worked. |
| `viewOrder` | array of UUID | Public stream only. Every check-in id in the order a fresh snapshot would list them. |

`seq` is **not** an event `seq`. It never moves the resume cursor and the frame is never folded
into session state. Two commits can land close together and their frames can arrive out of
order, so keep the frame with the highest `seq` and drop one lower than the one you hold. A frame
whose `seq` equals the one you hold replaces it.

The field is named `seq` deliberately. A client built before this frame existed folds any frame
type it does not recognise as an event, and its fold ignores a `seq` it has already applied. The
server only sends a frame once that commit's events have gone out on the same socket, so such a
client always drops it.

A resume ends with one fresh frame computed at the last `seq` it sent, and so does recovery
after the server's receiver fell behind. A fresh connect sends none: the snapshot carries `next`.
A client that catches up over HTTP and then resumes the socket gets its frame from that resume.

The rule `next` follows: Emergency check-ins first; then, when net control arranged the roster,
the first in the arranged order, otherwise Priority before Routine; each in roster order, never
the station being worked, and only stations not yet called this round. Once nobody is left, a
station that did not answer once is offered again, in roster order. A second no-answer is final
for the round. The worked-sink view never changes who is next.

## Event kinds

| Kind | Meaning |
|------|---------|
| `session.started` | The session went live. The owner payload carries `ncsCallsign`, the starter's callsign, when one was stored (since 2026-12-07). Redacted to `{}` on the public stream. |
| `session.closed` | The session closed. No further mutations accepted. |
| `session.note-set` | The net-level note changed. |
| `frequency.changed` | ONE way in moved to a new frequency. Carries `connectionId` naming which — a net can be reachable several ways at once, so a frequency with no connection beside it is unattributable. Added 2026-08-30. |
| `checkin.added` | A station was checked in. |
| `checkin.updated` | An entry was edited. |
| `checkin.removed` | An entry was removed. |
| `checkin.enriched` | A callbook answer arrived after the check-in committed: the server filled whichever of `name`, `location` and `grid` the entry still lacked, and the payload carries only those. The entry's version bumps. Server-minted, so the frame has no `actorId`. Redacted to `{checkInId}` on the public stream. Added 2026-11-22. |
| `roster.reordered` | The base roster order changed: a precedence reorder. No command writes it since 2026-10-18, when precedence moved to `roster.arranged`; logs recorded before then still carry it, including one after each event that sank a station under worked-sink. |
| `roster.arranged` | The base roster order was set: `order` is the new order, and `arranged` is `true` when net control arranged it, `false` for a precedence reorder, which clears an arrangement. The public stream keeps `order` only. Added 2026-10-18. |
| `roster.order-mode-set` | The roster ordering mode changed (`manual` or `worked-sink`). The public stream keeps `mode`. |
| `station.worked-set` | The working-station cursor moved, and the station it left is recorded worked. At most one station at a time. |
| `station.outcome-set` | One station's outcome for the current round was set: `worked`, `no-answer` with its `attempts`, or `none`. The payload is the value, not a change to count. Redacted to `{}` on the public stream. Added 2026-10-17. |
| `cursor.moved` | The working-station cursor moved, or cleared when `checkInId` is `null`, and no station was marked. Added 2026-10-17. |
| `round.started` | A new round of the roll call started: `round` is the round that starts, so the first explicit one is `2`. Every station's outcome moves into its history, tagged with the round that ended, and the cursor clears. A `round` that is not the current round plus one is ignored. Redacted to `{}` on the public stream. Added 2026-10-17. |
| `station.blocked` | An account was blocked from the session. |
| `ncs.stalled` | Net control's heartbeat was missed. The session is paused. |
| `ncs.resumed` | Net control returned to a paused net. |
| `control.handed-off` | Net control was handed off, or claimed while the net was paused. The owner payload carries `newNcsAccountId` and, when one was stored, `newNcsCallsign` (since 2026-12-07). Redacted to `{}` on the public stream. |

## Redaction on the public stream

The public stream projects an **allowlist** of public-safe payload keys per event kind. A field
is public only if it is explicitly projected — nothing leaks by default.

A newly added event **variant** fails to compile until its public projection is declared. A new
**field on an existing variant** does not, and once did not at all: the two check-in arms
ended in a rest pattern, so a field added to `checkin.added` compiled green and was silently
redacted. Both arms now name every field they drop, so a new one is a compile error a person has
to answer — but the guarantee is a code convention, not a property of the type system, and it
holds only for as long as those arms stay exhaustive.

| Kept | Omitted |
|------|---------|
| A moved way in's `connectionId` and its new frequency | `actorId` on every frame |
| Callsign and the check-in row id | `clientEventId` |
| Check-in `source` — staff or self | `name`, `location`, `signalReport` |
| `staying` on both check-in frames | The staff note on a check-in |
| `via` on both check-in frames, structured, when recorded | Corrections and operator ids |
| | `relayedBy` on both check-in frames — see below |
| | `addedByCallsign` on `checkin.added` |
| `precedence`, `traffic` and the public note on `checkin.updated` | Which account holds control |
| Roster order from a reorder or an arrangement | The net-level note's contents |
| Working-station cursor position, on `station.worked-set` and `cursor.moved` | Every roll-call outcome: `station.outcome-set` projects `{}` |
| The fact that a round started | The round number and every outcome history: `round.started` projects `{}` |
| That an entry was filled in late, and which: `checkin.enriched` projects `{checkInId}` | The fill itself: `name`, `location`, `grid` and `source` on `checkin.enriched` |
| | Whether net control arranged the roster: `roster.arranged` projects `{order}` |
| The next station and the roster's view order, on the `next` frame | Whether the round is complete: the public `next` frame has no `roundComplete` |
| The fact that control changed | |
| The fact that a net-level note changed | |

The stalled and resumed kinds are public: a paused net is visibly observable because the roster
freezes. Their payloads are empty — the fold derives control state from the kind alone.

`session.started`'s public payload is empty too, and that was decided rather than inherited: what
remains on it is the definition id and version and the starter's callsign, none of which the public
stream shows. The ways the net is reachable ride the snapshot, so a public subscriber that sees this
frame refetches rather than reading it. In practice no public subscriber ever sees it —
`session.started` is a session's first event, and the only `since` value whose replay would include
it is `0`, which is the fresh-connect branch that sends a snapshot instead.

A `roster.reordered` or `roster.arranged` frame carries the order and nothing per-station, so it
has no precedence label to withhold. The labels reach observers on `checkin.updated`.

The two check-in frames carry **different** field sets, because the two events do:

- `checkin.added` carries `checkInId`, `callsign`, `source` and `staying` always, plus `via` when
  the operator recorded which way in the station arrived on. Precedence, the traffic count and
  both notes are **edit-only fields**: a check-in event has no place to put them, so there is
  nothing to project. Do not expect a precedence label on an add; read it from the snapshot, or
  wait for the first `checkin.updated`. `via` is the one field that is set **at add** and
  therefore appears here as well as on the update — that is why it is on this frame and the four
  edit-only fields are not.
- `checkin.updated` carries `checkInId`, `callsign`, `staying` and `precedence` always, plus
  `traffic`, `publicNote` and `via` when the operator has set them. Every optional follows the
  same convention `actorId` does in the frame table above — **omitted**, not null, when absent —
  so a client must test for the key's presence, never for a null value.

On the **authenticated** stream, both check-in frames also carry `relayedBy` when the operator
recorded which station passed that station's traffic. Like `via` it is set **at add** and
editable afterwards, so it rides both frames rather than the update alone; unlike `via` it is a
plain callsign string with no label beside it, because a callsign is already the text a person
reads. Added 2026-09-02.

The authenticated `checkin.added` frame also carries `addedByCallsign` (since 2026-12-07) on a
staff-entered check-in: the callsign the logging operator held when they logged it. It is stored
with the event, so a frame replayed later, and the snapshot's roster row, still name that
operator after their account is deleted. Omitted, not null, for a self check-in and when no
callsign was stored. Never on the public stream: it names an operator, like the account ids the
public stream redacts.

`relayedBy` is **never** on the public stream, and that is a decision rather than an oversight.
`via` names a connection the net owner published — the same page already lists it, and the public
`frequency.changed` delta already names its id. `relayedBy` names a third-party station that never
checked in and appears nowhere else on that page, which puts it with the operator account id the
public stream redacts, not with `via`. An observer watching a public roster wants to know how to
reach the net, not who passed the traffic.

`via` is a `kind`-discriminated object, never two nullable keys:
`{"kind":"connection","connectionId":"…"}` names one of the connections in the session snapshot
by its stable id, and `{"kind":"unlisted","text":"…"}` carries the operator's own words for a way
the net does not list. The public stream carries the **structured** value and no label — resolve
it against the snapshot's `connections`, which the same stream already publishes. That resolution
yields the connection's **current** frequency; the stream carries no per-check-in frequency, so a
station checked in before a mid-session move reads as being on the frequency the net is on now,
not the one it was worked on. An absent `via`
means *nobody recorded one*, which is a different fact from *arrived on the net's first
connection*; never substitute one for the other.

`relayedBy` and `via` are **two different facts** and neither substitutes for the other: one says
how the traffic travelled, the other says who passed it. A station may carry both, either, or
neither, and an edit that changes one never touches the other. `relayedBy` is also distinct from
the entry's own entering operator, which names the NetRoll account that typed it.

Per-station notes are **two** fields. The **public note** is written for everyone watching and
rides the public stream; the **staff note** is operator-private and rides no public frame. The
persisted key for the staff note is still `notes`, so every event written before the split
decodes into the private field.

## Constraints

- Deltas arrive in ascending `seq`. A client that folds them in order and tracks the highest
  `seq` can always resume with no gaps and no duplicates.
- Applying the same event twice never duplicates a roster entry. A retried check-in
  by staff is added once only if it carries the same `clientEventId`; a repeated self check-in is
  never added twice.
- The propagation target is about two seconds at the 95th percentile, measured from
  just after the server's commit to its WebSocket send. It excludes the network and device
  rendering.
- Postgres is the ordering authority. After each commit the server notifies its open
  sockets from memory. A socket that falls behind is caught up from Postgres, and a client that
  reconnects recovers through the `?since=` resume path.
- Account-less clients get a read-only stream with no write capability.

## See also

- [HTTP API](http-api.md) — the `?since=` catch-up endpoints and every mutation
- [Live updates](../live-sessions/live-updates.md) — the same mechanism for a non-integrator
- [ARCHITECTURE.md](https://github.com/nkbooth/netroll/blob/main/ARCHITECTURE.md) on GitHub
