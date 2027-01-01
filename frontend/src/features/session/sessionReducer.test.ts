// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import {
  DEFAULT_SESSION_STATE,
  fold,
  outcomeFromWire,
  replay,
  workedInAnyRound,
  type OutcomeHistoryItem,
  type SessionState,
  type StationOutcome,
} from "./sessionReducer";
import type { ViaWire } from "../nets/connectionPresentation";
import { buildRoster } from "./sessionStore";
import type {
  CheckinAddedEvent,
  FrequencyChangedEvent,
  SessionClosedEvent,
  SessionStartedEvent,
  WireEvent,
} from "./sessionWire";

// A session carries its ways IN, not one frequency. The fixtures
// below reach the net on one HF connection unless a test says otherwise.
function hfWay(plannedFrequencyHz = 14_230_000) {
  return {
    id: "00000000-0000-0000-0000-000000001604",
    position: 0,
    kind: "hf",
    plannedFrequencyHz,
    band: "20m",
    mode: "ssb",
    repeaterOffsetHz: null,
    toneMode: null,
    toneValue: null,
    node: null,
    reflector: null,
    network: null,
    talkgroup: null,
    label: null,
    detail: null,
  };
}


/**
 * These mirror the Rust `fold.rs` proptest/unit cases BYTE-FOR-BYTE in intent
 * Idempotency guard first, scalars last-write-wins, roster
 * append-with-dedupe keyed on `checkInId` (NOT `clientEventId`), `lastSeq`
 * advance, and totality on illegal orderings. Assertions are on STATE
 * transitions, never rendered text (house TDD rule).
 */

const uuid = (n: number): string =>
  `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;

function started(seq: number, at: string, _hz: number): SessionStartedEvent {
  return {
    seq,
    kind: "session.started",
    actorId: uuid(100),
    at,
    payload: {
      definitionId: uuid(7),
      definitionVersion: 3,
    },
  };
}

function freq(
  seq: number,
  at: string,
  connectionId: string,
  hz: number,
): FrequencyChangedEvent {
  return {
    seq,
    kind: "frequency.changed",
    at,
    payload: { connectionId, operatingFrequencyHz: hz },
  };
}

// `actorId: null` forces an OMITTED actor (no key); the default supplies one.
function checkin(
  seq: number,
  at: string,
  id: number,
  call: string,
  actorId: string | null = uuid(200),
): CheckinAddedEvent {
  const base: CheckinAddedEvent = {
    seq,
    kind: "checkin.added",
    at,
    payload: { checkInId: uuid(id), callsign: call },
  };
  return actorId === null ? base : { ...base, actorId };
}

function closed(seq: number, at: string): SessionClosedEvent {
  return { seq, kind: "session.closed", actorId: uuid(100), at, payload: {} };
}

function updated(
  seq: number,
  at: string,
  id: number,
  payload: Partial<{ callsign: string; name: string; location: string; grid: string; signalReport: string; staying: "staying-for-comments" | "in-and-out"; precedence: "routine" | "priority" | "emergency"; traffic: number; via: ViaWire }> & { callsign: string },
): WireEvent {
  // precedence is a required wire field on checkin.updated — default it to
  // "routine" so callers exercising only the older fields stay unchanged.
  return {
    seq,
    kind: "checkin.updated",
    actorId: uuid(300),
    at,
    payload: { checkInId: uuid(id), precedence: "routine", ...payload },
  };
}

function enriched(
  seq: number,
  at: string,
  id: number,
  payload: Partial<{ name: string; location: string; grid: string; source: "profile" | "roster-memory" | "qrz" | "hamcall" }> = {},
): WireEvent {
  // Server-minted: no actorId, ever.
  return { seq, kind: "checkin.enriched", at, payload: { checkInId: uuid(id), ...payload } };
}

function removed(seq: number, at: string, id: number): WireEvent {
  return { seq, kind: "checkin.removed", actorId: uuid(300), at, payload: { checkInId: uuid(id) } };
}

function blocked(seq: number, at: string, accountId: number): WireEvent {
  return {
    seq,
    kind: "station.blocked",
    actorId: uuid(300),
    at,
    payload: { accountId: uuid(accountId) },
  };
}

function reordered(seq: number, at: string, order: number[]): WireEvent {
  return {
    seq,
    kind: "roster.reordered",
    actorId: uuid(300),
    at,
    payload: { order: order.map(uuid) },
  };
}

function workedSet(seq: number, at: string, id: number | null): WireEvent {
  return {
    seq,
    kind: "station.worked-set",
    actorId: uuid(300),
    at,
    payload: { checkInId: id === null ? null : uuid(id) },
  };
}

function noteSet(seq: number, at: string, note: string | null): WireEvent {
  const base = { seq, kind: "session.note-set" as const, actorId: uuid(300), at };
  // The wire omits `note` when cleared (omit-optional); include it only when set.
  return note === null
    ? ({ ...base, payload: {} } as WireEvent)
    : ({ ...base, payload: { note } } as WireEvent);
}

function orderModeSet(seq: number, at: string, mode: string | null): WireEvent {
  const base = { seq, kind: "roster.order-mode-set" as const, actorId: uuid(300), at };
  // An absent `mode` (`null` here) is a shape the reducer must stay total over.
  // It was once also what the PUBLIC wire projected for this kind;
  // the public delta now carries the token (see the test below), so an
  // absent key is a defensive case rather than an expected one.
  return mode === null
    ? ({ ...base, payload: {} } as unknown as WireEvent)
    : ({ ...base, payload: { mode } } as unknown as WireEvent);
}

describe("sessionReducer.fold", () => {
  it("default state is empty, scheduled, with a zero cursor", () => {
    const s = DEFAULT_SESSION_STATE;
    expect(s.lifecycle).toBe("scheduled");
    expect(s.lastSeq).toBe(0);
    expect(s.roster).toEqual([]);
    expect(s.startedAt).toBeNull();
    expect(s.connections).toEqual([]);
  });

  it("session.started sets live, start instant, and provenance", () => {
    const s = fold(DEFAULT_SESSION_STATE, started(1, "2026-07-16T00:00:01Z", 14_250_000));
    expect(s.lifecycle).toBe("live");
    expect(s.startedAt).toBe("2026-07-16T00:00:01Z");
    expect(s.definitionId).toBe(uuid(7));
    expect(s.definitionVersion).toBe(3);
    expect(s.lastSeq).toBe(1);
  });

  it("frequency.changed moves only the connection it names", () => {
    // A net with two ways in retunes ONE of them. Before the
    // event named its connection, this reducer had a single scalar and the
    // other way silently inherited the number.
    const hf = hfWay();
    const repeater = { ...hfWay(146_940_000), id: uuid(0x99), position: 1, kind: "repeater" };
    const seeded = {
      ...DEFAULT_SESSION_STATE,
      connections: [hf, repeater],
    };
    const s = [started(1, "a", 14_250_000), freq(2, "b", hf.id, 7_200_000)].reduce(
      fold,
      seeded,
    );
    expect(s.connections[0]?.plannedFrequencyHz).toBe(7_200_000);
    expect(s.connections[1]?.plannedFrequencyHz).toBe(146_940_000);
    expect(s.lifecycle).toBe("live");
    expect(s.lastSeq).toBe(2);
  });

  it("checkin.added appends one roster row with envelope provenance", () => {
    const s = replay(
      [started(1, "a", 14_250_000), checkin(2, "2026-07-16T00:00:02Z", 42, "W1AW")],
      0,
    );
    expect(s.roster).toHaveLength(1);
    expect(s.roster[0]).toEqual({
      checkInId: uuid(42),
      callsign: "W1AW",
      addedAt: "2026-07-16T00:00:02Z",
      addedBy: uuid(200),
      // Stored at add for a staff add whose logger had a callsign; this add carried none.
      addedByCallsign: null,
      source: "staff",
      signalReport: null,
      staying: "in-and-out",
      name: null,
      location: null,
      grid: null,
      precedence: "routine",
      traffic: null,
      notes: null,
      // Both notes are edit-only, so an add carries neither. This is
      // an EXHAUSTIVE `toEqual`, deliberately — a new roster field that nobody
      // decided about fails right here.
      publicNote: null,
      // `via` IS an add-time field, unlike the eight edit-only
      // ones — this add simply carried no key, which means nobody recorded a
      // way in and never means "the net's first connection".
      via: null,
      // `relayed_by` is an add-time field too, and an add with no
      // key folds to null — NOT RELAYED.
      relayedBy: null,
      outcome: null,
      outcomeHistory: [],
      version: 1,
      corrections: [],
    });
  });

  it("checkin.added folds source (self/staff) and defaults an omitted source to staff", () => {
    // The self path is the only producer of `source: "self"`; a staff add or
    // an omitted-source event folds to `staff` (additive-compat).
    const selfAdd: CheckinAddedEvent = {
      seq: 2,
      kind: "checkin.added",
      at: "b",
      actorId: uuid(200),
      payload: { checkInId: uuid(43), callsign: "N1CCK", source: "self" },
    };
    const legacyAdd: CheckinAddedEvent = {
      seq: 3,
      kind: "checkin.added",
      at: "c",
      actorId: uuid(201),
      payload: { checkInId: uuid(44), callsign: "K1XYZ" },
    };
    const s = replay([started(1, "a", 14_250_000), selfAdd, legacyAdd], 0);
    expect(s.roster[0].source).toBe("self");
    expect(s.roster[1].source).toBe("staff");
  });

  it("checkin.added projects signalReport and staying onto the roster row", () => {
    const withFields: CheckinAddedEvent = {
      seq: 2,
      kind: "checkin.added",
      at: "b",
      actorId: uuid(200),
      payload: {
        checkInId: uuid(42),
        callsign: "W1AW",
        signalReport: "599",
        staying: "staying-for-comments",
      },
    };
    const s = replay([started(1, "a", 14_250_000), withFields], 0);
    expect(s.roster[0].signalReport).toBe("599");
    expect(s.roster[0].staying).toBe("staying-for-comments");
  });

  it("checkin.added projects name and location onto the roster row", () => {
    // The prefilled identity committed at add time is folded verbatim onto the
    // roster entry (no longer hard-coded null) — the client mirror of the Rust
    // fold. A field-less add still folds them to null (below).
    const withIdentity: CheckinAddedEvent = {
      seq: 2,
      kind: "checkin.added",
      at: "b",
      actorId: uuid(200),
      payload: {
        checkInId: uuid(42),
        callsign: "W1AW",
        name: "Maria",
        location: "Hartford, CT",
      },
    };
    const s = replay([started(1, "a", 14_250_000), withIdentity], 0);
    expect(s.roster[0].name).toBe("Maria");
    expect(s.roster[0].location).toBe("Hartford, CT");
    expect(s.roster[0].version).toBe(1);
    expect(s.roster[0].corrections).toEqual([]);
  });

  it("checkin.added folds absent name/location/grid to null (additive-compat)", () => {
    // `checkin` builds a callsign-only payload with NO name/location/grid keys —
    // exactly the shape an older delta (or a redacted public delta) carries.
    const event = checkin(2, "2026-07-16T00:00:02Z", 42, "W1AW");
    expect(event.payload).not.toHaveProperty("grid");
    const s = replay([started(1, "a", 14_250_000), event], 0);
    expect(s.roster[0].name).toBeNull();
    expect(s.roster[0].location).toBeNull();
    expect(s.roster[0].grid).toBeNull();
  });

  it("checkin.added projects a grid onto the roster row, independent of location", () => {
    // Two distinct fields on one add — a place name AND a locator.
    const withGrid: CheckinAddedEvent = {
      seq: 2,
      kind: "checkin.added",
      at: "b",
      actorId: uuid(200),
      payload: {
        checkInId: uuid(42),
        callsign: "W1AW",
        location: "Hartford, CT",
        grid: "FN31pr",
      },
    };
    const s = replay([started(1, "a", 14_250_000), withGrid], 0);
    expect(s.roster[0].location).toBe("Hartford, CT");
    expect(s.roster[0].grid).toBe("FN31pr");
    expect(s.roster[0].corrections).toEqual([]);
  });

  it("checkin.added defaults staying to in-and-out and signalReport to null when absent (HISTORICAL entry)", () => {
    // A HISTORICAL delta carries no staying key. A PUBLIC one does:
    // `ws/protocol.rs`'s public `checkin.added` arm projects `staying`, so an
    // observer's live add carries the operator's value and never reaches this
    // default.
    //
    // The OLD half is still true and is the whole of what this test now guards:
    // an older delta in the append-only log carries neither key, and the fold
    // must default them rather than leave them `undefined` (additive-compat).
    // `signalReport` is still absent on the public wire too — it is one of the
    // fields that stayed redacted — but that is not what this fixture is.
    const s = replay(
      [started(1, "a", 14_250_000), checkin(2, "b", 42, "W1AW")],
      0,
    );
    expect(s.roster[0].staying).toBe("in-and-out");
    expect(s.roster[0].signalReport).toBeNull();
  });

  it("a check-in with an omitted actorId folds addedBy to null", () => {
    // OMITTED actorId (no key) becomes the null-when-absent roster `addedBy`.
    const s = replay(
      [started(1, "a", 14_250_000), checkin(2, "b", 42, "W1AW", null)],
      0,
    );
    expect(s.roster[0].addedBy).toBeNull();
  });

  it("a duplicate checkInId at an advancing seq does not grow the roster", () => {
    const s = replay(
      [
        started(1, "a", 14_250_000),
        checkin(2, "b", 42, "W1AW"),
        checkin(3, "c", 42, "W1AW"),
      ],
      0,
    );
    expect(s.roster).toHaveLength(1);
    expect(s.lastSeq).toBe(3);
  });

  it("dedupe keys on checkInId, NOT clientEventId (distinct clientEventId, same checkInId)", () => {
    // Same entity id, different optimistic ids at advancing seqs: still one row.
    const first: CheckinAddedEvent = {
      seq: 2,
      kind: "checkin.added",
      at: "b",
      payload: { checkInId: uuid(42), callsign: "W1AW", clientEventId: uuid(1) },
    };
    const second: CheckinAddedEvent = {
      seq: 3,
      kind: "checkin.added",
      at: "c",
      payload: { checkInId: uuid(42), callsign: "W1AW", clientEventId: uuid(2) },
    };
    const s = replay([started(1, "a", 14_250_000), first, second], 0);
    expect(s.roster).toHaveLength(1);
  });

  it("distinct checkInIds preserve seq insertion order", () => {
    const s = replay(
      [
        started(1, "a", 14_250_000),
        checkin(2, "b", 42, "W1AW"),
        checkin(3, "c", 43, "N1CCK"),
      ],
      0,
    );
    expect(s.roster.map((r) => r.checkInId)).toEqual([uuid(42), uuid(43)]);
  });

  it("session.closed sets closed lifecycle and closed instant", () => {
    const s = replay([started(1, "a", 14_250_000), closed(2, "2026-07-16T01:00:00Z")], 0);
    expect(s.lifecycle).toBe("closed");
    expect(s.closedAt).toBe("2026-07-16T01:00:00Z");
    expect(s.lastSeq).toBe(2);
  });

  it("a non-advancing seq is an inert no-op for every kind", () => {
    const base = fold(DEFAULT_SESSION_STATE, started(5, "a", 14_250_000));
    expect(fold(base, freq(5, "z", hfWay().id, 7_200_000))).toEqual(base);
    expect(fold(base, checkin(2, "z", 1, "W1AW"))).toEqual(base);
    expect(fold(base, started(5, "z", 1_000_000))).toEqual(base);
    expect(fold(base, closed(3, "z"))).toEqual(base);
  });

  it("returns the SAME reference on an inert event (no needless copy)", () => {
    const base = fold(DEFAULT_SESSION_STATE, started(5, "a", 14_250_000));
    expect(fold(base, freq(5, "z", hfWay().id, 7_200_000))).toBe(base);
  });

  // A client built before the `next` frame routes every frame it does not know
  // into this fold. The server labels the frame with the seq of a commit whose
  // events it has already sent, so the guard above makes it inert.
  it("folds a next frame at an already-applied seq to the same state", () => {
    const base = fold(DEFAULT_SESSION_STATE, started(5, "a", 14_250_000));
    const frame = { type: "next", seq: 5, next: null, roundComplete: false };
    expect(fold(base, frame as unknown as WireEvent)).toBe(base);
  });

  it("is total on illegal orderings — never throws, projects close-before-start", () => {
    const s = replay([closed(1, "x"), started(2, "y", 14_250_000)], 0);
    expect(s.closedAt).toBe("x");
    expect(s.lifecycle).toBe("live");
    expect(s.lastSeq).toBe(2);
  });

  it("does not mutate the input state (immutability)", () => {
    const before = { ...DEFAULT_SESSION_STATE, roster: [] };
    const snapshot = JSON.stringify(before);
    fold(before, started(1, "a", 14_250_000));
    expect(JSON.stringify(before)).toBe(snapshot);
  });

  it("folds a station.blocked as an advancing no-op that leaves the roster intact", () => {
    // The block is enforced server-side (the self-check-in 403) and its
    // roster effect rides the accompanying checkin.removed — the public reducer
    // needs NO state from station.blocked, so folding it must advance the cursor
    // without corrupting the roster, lifecycle, or working cursor.
    let s = fold(DEFAULT_SESSION_STATE, started(1, "2026-07-16T00:00:00Z", 14_250_000));
    s = fold(s, checkin(2, "2026-07-16T00:00:01Z", 42, "W1AW"));
    const before = s;
    const next = fold(s, blocked(3, "2026-07-16T00:00:02Z", 500));
    expect(next.lastSeq).toBe(3);
    expect(next.roster).toEqual(before.roster);
    expect(next.lifecycle).toBe(before.lifecycle);
    expect(next.workingCheckInId).toBe(before.workingCheckInId);
  });

  it("a non-advancing station.blocked is inert", () => {
    let s = fold(DEFAULT_SESSION_STATE, started(1, "a", 14_250_000));
    s = fold(s, checkin(2, "b", 42, "W1AW"));
    // seq <= lastSeq: absorbed as a no-op, same reference returned.
    expect(fold(s, blocked(2, "c", 500))).toBe(s);
  });

  it("absorbs an unrecognized future `kind` as an advancing no-op instead of throwing", () => {
    // Kind tokens are an additive-only server contract (sessionWire.ts docs):
    // an old client can receive a `kind` newer than its own union before it
    // redeploys. `as unknown as WireEvent` simulates that wire reality past
    // the type system, which cannot express "a kind I don't know about yet."
    const base = fold(DEFAULT_SESSION_STATE, started(1, "a", 14_250_000));
    const fromTheFuture = {
      seq: 2,
      kind: "net.paused",
      at: "z",
      payload: {},
    } as unknown as WireEvent;
    const next = fold(base, fromTheFuture);
    expect(next.lastSeq).toBe(2);
    expect(next.roster).toEqual(base.roster);
    expect(next.lifecycle).toBe(base.lifecycle);
  });
});

describe("sessionReducer.replay", () => {
  it("folds only events with seq > since (the resuming-client tail)", () => {
    const log: WireEvent[] = [
      started(1, "a", 14_250_000),
      checkin(2, "b", 42, "W1AW"),
      checkin(3, "c", 43, "N1CCK"),
    ];
    const tail = replay(log, 1);
    // Only seq > 1 applied: two check-ins, but no start ⇒ still scheduled.
    expect(tail.lifecycle).toBe("scheduled");
    expect(tail.roster).toHaveLength(2);
    expect(tail.lastSeq).toBe(3);
  });

  it("reapplying the whole log twice equals applying it once (idempotent)", () => {
    const log: WireEvent[] = [
      started(1, "a", 14_250_000),
      checkin(2, "b", 42, "W1AW"),
      freq(3, "c", hfWay().id, 7_200_000),
    ];
    const once = replay(log, 0);
    const twice = replay([...log, ...log], 0);
    expect(twice).toEqual(once);
  });

  it("folding the tail onto the prefix equals the full fold (composition)", () => {
    const log: WireEvent[] = [
      started(1, "a", 14_250_000),
      checkin(2, "b", 42, "W1AW"),
      checkin(3, "c", 43, "N1CCK"),
      closed(4, "d"),
    ];
    for (const since of [0, 1, 2, 3, 4]) {
      const whole = replay(log, 0);
      const prefix = replay(
        log.filter((e) => e.seq <= since),
        0,
      );
      const composed = log
        .filter((e) => e.seq > since)
        .reduce(fold, prefix);
      expect(composed).toEqual(whole);
      // The delta a resuming client applies equals replay(log, since).
      expect(replay(log, since)).toEqual(replay(log.filter((e) => e.seq > since), 0));
    }
  });
});

describe("sessionReducer.fold — checkin.enriched", () => {
  const base = () =>
    replay(
      [
        started(1, "2026-07-16T00:00:01Z", 14_250_000),
        checkin(2, "2026-07-16T00:00:02Z", 42, "W1AW"),
      ],
      0,
    );

  it("fills only the still-empty fields, keeps an edit's value, bumps the version and derives nothing", () => {
    const edited = fold(base(), updated(3, "2026-07-16T00:00:03Z", 42, { callsign: "W1AW", name: "Xavier" }));
    const s = fold(
      edited,
      enriched(4, "2026-07-16T00:00:04Z", 42, { name: "Yolanda", location: "Lowell, MA", source: "qrz" }),
    );
    expect(s.roster[0].name).toBe("Xavier");
    expect(s.roster[0].location).toBe("Lowell, MA");
    expect(s.roster[0].grid).toBeNull();
    expect(s.roster[0].version).toBe(3);
    expect(s.roster[0].corrections).toHaveLength(1);
    expect(s.roster[0].corrections[0].field).toBe("name");
  });

  it("fills an empty name and derives no correction", () => {
    const before = base();
    expect(before.roster[0].name).toBeNull();
    const s = fold(before, enriched(3, "2026-07-16T00:00:03Z", 42, { name: "Yolanda" }));
    expect(s.roster[0].name).toBe("Yolanda");
    expect(s.roster[0].location).toBeNull();
    expect(s.roster[0].version).toBe(2);
    expect(s.roster[0].corrections).toEqual([]);
  });

  it("changes no field on a full entry and still bumps the version", () => {
    const full: WireEvent = {
      seq: 2,
      kind: "checkin.added",
      actorId: uuid(200),
      at: "2026-07-16T00:00:02Z",
      payload: { checkInId: uuid(42), callsign: "W1AW", name: "Ada", location: "Boston", grid: "FN42" },
    };
    const s = fold(
      replay([started(1, "2026-07-16T00:00:01Z", 14_250_000), full], 0),
      enriched(3, "2026-07-16T00:00:03Z", 42, { name: "Bob", location: "Cambridge", grid: "FN31" }),
    );
    expect(s.roster[0].name).toBe("Ada");
    expect(s.roster[0].location).toBe("Boston");
    expect(s.roster[0].grid).toBe("FN42");
    expect(s.roster[0].version).toBe(2);
    expect(s.roster[0].corrections).toEqual([]);
  });

  it("is a no-op for a removed id that still advances the cursor", () => {
    const before = fold(
      fold(base(), checkin(3, "2026-07-16T00:00:03Z", 43, "K2ABC")),
      removed(4, "2026-07-16T00:00:04Z", 42),
    );
    const s = fold(before, enriched(5, "2026-07-16T00:00:05Z", 42, { name: "Gone", grid: "AA00" }));
    expect(s.roster).toEqual(before.roster);
    expect(s.lastSeq).toBe(5);
  });

  it("applies after the session closed", () => {
    const s = fold(
      fold(base(), closed(3, "2026-07-16T00:00:03Z")),
      enriched(4, "2026-07-16T00:00:04Z", 42, { grid: "FN31pr" }),
    );
    expect(s.lifecycle).toBe("closed");
    expect(s.roster[0].grid).toBe("FN31pr");
    expect(s.roster[0].version).toBe(2);
  });

  it("moves no cursor, changes no order seq and no roll seq", () => {
    const before = fold(
      fold(base(), checkin(3, "2026-07-16T00:00:03Z", 43, "K2ABC")),
      { seq: 4, kind: "station.worked-set", actorId: uuid(300), at: "2026-07-16T00:00:04Z", payload: { checkInId: uuid(43) } },
    );
    const s = fold(before, enriched(5, "2026-07-16T00:00:05Z", 42, { name: "Fred", location: "Scottsdale, AZ", grid: "DM32af" }));
    expect(s.roster[0].version).toBe(2);
    expect(s.workingCheckInId).toBe(before.workingCheckInId);
    expect(s.orderSeq).toBe(before.orderSeq);
    expect(s.rollSeq).toBe(before.rollSeq);
    expect(s.roster.map((e) => e.checkInId)).toEqual(before.roster.map((e) => e.checkInId));
  });

  it("a PUBLIC delta carrying only the id fills nothing and bumps the version by one", () => {
    const s = fold(base(), enriched(3, "2026-07-16T00:00:03Z", 42));
    expect(s.roster[0].name).toBeNull();
    expect(s.roster[0].location).toBeNull();
    expect(s.roster[0].grid).toBeNull();
    expect(s.roster[0].version).toBe(2);
    expect(s.roster[0].corrections).toEqual([]);
  });
});

describe("sessionReducer.fold — checkin.updated / checkin.removed", () => {
  const base = () =>
    replay(
      [
        started(1, "2026-07-16T00:00:01Z", 14_250_000),
        checkin(2, "2026-07-16T00:00:02Z", 42, "W1AW"),
      ],
      0,
    );

  it("checkin.added starts at version 1 with no corrections and null name/location", () => {
    const s = base();
    expect(s.roster[0].version).toBe(1);
    expect(s.roster[0].corrections).toEqual([]);
    expect(s.roster[0].name).toBeNull();
    expect(s.roster[0].location).toBeNull();
  });

  it("checkin.updated replaces the editable fields and bumps the version", () => {
    const s = fold(
      base(),
      updated(3, "2026-07-16T00:00:03Z", 42, {
        callsign: "W1AX",
        name: "Maria",
        location: "Hartford, CT",
        signalReport: "599",
        staying: "staying-for-comments",
      }),
    );
    expect(s.roster).toHaveLength(1);
    expect(s.roster[0].callsign).toBe("W1AX");
    expect(s.roster[0].name).toBe("Maria");
    expect(s.roster[0].location).toBe("Hartford, CT");
    expect(s.roster[0].signalReport).toBe("599");
    expect(s.roster[0].staying).toBe("staying-for-comments");
    expect(s.roster[0].version).toBe(2);
  });

  it("derives a correction per CHANGED field only (old==new derives nothing)", () => {
    // Change callsign only; name/location stay absent, staying stays in-and-out.
    const s = fold(base(), updated(3, "2026-07-16T00:00:03Z", 42, { callsign: "W1AX" }));
    expect(s.roster[0].corrections).toEqual([
      { field: "callsign", from: "W1AW", to: "W1AX", at: "2026-07-16T00:00:03Z" },
    ]);
  });

  it("derives a grid correction between the location and signal-report ones", () => {
    // The derived-correction ORDER is the shared contract with the
    // Rust fold (callsign, name, location, grid, signal-report, staying, …).
    const s = fold(
      base(),
      updated(3, "2026-07-16T00:00:03Z", 42, {
        callsign: "W1AW",
        location: "Hartford, CT",
        grid: "FN31",
        signalReport: "599",
      }),
    );
    expect(s.roster[0].grid).toBe("FN31");
    expect(s.roster[0].corrections.map((c) => c.field)).toEqual([
      "location",
      "grid",
      "signal-report",
    ]);
    expect(s.roster[0].corrections[1]).toEqual({
      field: "grid",
      from: null,
      to: "FN31",
      at: "2026-07-16T00:00:03Z",
    });
  });

  it("an unchanged grid derives no correction, and clearing one derives a to-null", () => {
    const withGrid = fold(
      base(),
      updated(3, "2026-07-16T00:00:03Z", 42, { callsign: "W1AW", grid: "FN31" }),
    );
    // Re-sending the SAME grid must derive nothing new — this is the `None`
    // vs `None` / equal-value guard a historical replay depends on.
    const unchanged = fold(
      withGrid,
      updated(4, "2026-07-16T00:00:04Z", 42, { callsign: "W1AW", grid: "FN31" }),
    );
    expect(unchanged.roster[0].corrections).toHaveLength(1);
    const cleared = fold(
      unchanged,
      updated(5, "2026-07-16T00:00:05Z", 42, { callsign: "W1AW" }),
    );
    expect(cleared.roster[0].grid).toBeNull();
    expect(cleared.roster[0].corrections[1]).toEqual({
      field: "grid",
      from: "FN31",
      to: null,
      at: "2026-07-16T00:00:05Z",
    });
  });

  it("an update with all fields unchanged derives no correction but still bumps version", () => {
    const s = fold(base(), updated(3, "2026-07-16T00:00:03Z", 42, { callsign: "W1AW" }));
    expect(s.roster[0].corrections).toEqual([]);
    expect(s.roster[0].version).toBe(2);
  });

  it("checkin.updated on an absent id is a no-op that still advances the cursor", () => {
    const s = fold(base(), updated(3, "2026-07-16T00:00:03Z", 999, { callsign: "N0BODY" }));
    expect(s.roster).toHaveLength(1);
    expect(s.roster[0].callsign).toBe("W1AW");
    expect(s.roster[0].version).toBe(1);
    expect(s.lastSeq).toBe(3);
  });

  it("checkin.removed drops the row while the cursor advances; absent id is inert", () => {
    const withTwo = fold(base(), checkin(3, "2026-07-16T00:00:03Z", 43, "N1CCK"));
    const s = fold(withTwo, removed(4, "2026-07-16T00:00:04Z", 42));
    expect(s.roster).toHaveLength(1);
    expect(s.roster[0].checkInId).toBe(uuid(43));
    const s2 = fold(s, removed(5, "2026-07-16T00:00:05Z", 999));
    expect(s2.roster).toHaveLength(1);
    expect(s2.lastSeq).toBe(5);
  });

  it("a non-advancing seq is inert for the new kinds too", () => {
    const s = base();
    expect(fold(s, updated(2, "x", 42, { callsign: "W9XX" }))).toEqual(s);
    expect(fold(s, removed(1, "x", 42))).toEqual(s);
  });

  it("checkin.added defaults precedence to routine and traffic to null", () => {
    const s = base();
    expect(s.roster[0].precedence).toBe("routine");
    expect(s.roster[0].traffic).toBeNull();
  });

  it("checkin.updated replaces precedence/traffic and derives corrections after staying", () => {
    const s = fold(
      base(),
      updated(3, "2026-07-16T00:00:03Z", 42, {
        callsign: "W1AW",
        precedence: "emergency",
        traffic: 3,
      }),
    );
    expect(s.roster[0].precedence).toBe("emergency");
    expect(s.roster[0].traffic).toBe(3);
    // The two new corrections are appended AFTER the staying check, in the SAME
    // order as the Rust fold (precedence then traffic).
    expect(s.roster[0].corrections).toEqual([
      { field: "precedence", from: "routine", to: "emergency", at: "2026-07-16T00:00:03Z" },
      { field: "traffic", from: null, to: "3", at: "2026-07-16T00:00:03Z" },
    ]);
  });

  it("checkin.updated with a HISTORICAL payload missing precedence keeps the prior value, not undefined", () => {
    // The account-less `checkin.updated` payload is NOT redacted to
    // `{ checkInId, callsign }`: the public arm projects `staying` and
    // `precedence` always, and `traffic`/`publicNote` when present. Only a
    // HISTORICAL payload is missing them.
    //
    // The SHAPE this test folds is still real and still has to fold safely — it
    // is an older event in the append-only log, which carries no precedence key
    // because the field did not exist when it was written. The TS type promises
    // `precedence` is always present; that promise holds on the live wire, owner
    // and public alike, and not on history. So: no corrupted `undefined`
    // precedence, and no bogus derived correction on replay.
    const s = fold(base(), {
      seq: 3,
      kind: "checkin.updated",
      at: "2026-07-16T00:00:03Z",
      payload: { checkInId: uuid(42), callsign: "W1AW" },
    } as WireEvent);
    expect(s.roster[0].precedence).toBe("routine");
    expect(s.roster[0].traffic).toBeNull();
    expect(s.roster[0].corrections).toEqual([]);
  });

  it("a PUBLIC checkin.updated delta carrying staying/precedence/traffic/publicNote folds to THOSE values, not the absent-key defaults", () => {
    // The frontend half, and the assertion that would have
    // caught the cheapest wrong implementation.
    //
    // The public wire once sent NEITHER key, and the defaults at the top
    // of this arm (`staying ?? "in-and-out"`, `precedence ?? "routine"`) supplied
    // a value the component could not tell from a real one. Passing `showStaying`
    // and `showPrecedence` on the public page without widening the SERVER
    // therefore renders "In & out / Routine" against EVERY station, including
    // one holding emergency traffic — it renders, it passes axe, and nothing
    // reds. This test reds for exactly that mutation: it seeds NON-DEFAULT
    // values and asserts the fold carries them, so a reverted server projection
    // cannot pass it.
    const s = fold(base(), {
      seq: 3,
      kind: "checkin.updated",
      at: "2026-07-16T00:00:03Z",
      payload: {
        checkInId: uuid(42),
        callsign: "W1AW",
        staying: "staying-for-comments",
        precedence: "emergency",
        traffic: 3,
        publicNote: "relaying for the county EOC",
      },
    } as WireEvent);
    expect(s.roster[0].staying).toBe("staying-for-comments");
    expect(s.roster[0].precedence).toBe("emergency");
    expect(s.roster[0].traffic).toBe(3);
    expect(s.roster[0].publicNote).toBe("relaying for the county EOC");
    // The public note derives NO correction — it inherits the staff note's rule
    // exactly (running commentary, not a corrected mis-entry).
    expect(
      s.roster[0].corrections.some((c) => (c.field as string) === "publicNote"),
    ).toBe(false);
  });

  it("checkin.updated with no publicNote key folds it to null and leaves the staff note alone", () => {
    // A HISTORICAL payload written before the public note existed carries no
    // public-note key at all. It decodes to `null` — not `undefined`, and not
    // by blanking anything already stored under `notes`.
    let s = fold(base(), {
      seq: 3,
      kind: "checkin.updated",
      at: "2026-07-16T00:00:03Z",
      payload: {
        checkInId: uuid(42),
        callsign: "W1AW",
        precedence: "routine",
        notes: "the staff note, written months ago",
      },
    } as WireEvent);
    expect(s.roster[0].notes).toBe("the staff note, written months ago");
    expect(s.roster[0].publicNote).toBeNull();
    s = fold(s, {
      seq: 4,
      kind: "checkin.updated",
      at: "2026-07-16T00:00:04Z",
      payload: { checkInId: uuid(42), callsign: "W1AW", precedence: "routine" },
    } as WireEvent);
    expect(s.roster[0].publicNote).toBeNull();
  });

  it("roster.reordered reorders the roster to the given order and advances the cursor", () => {
    let s = base(); // 42 present
    s = fold(s, checkin(3, "2026-07-16T00:00:03Z", 43, "N1CCK"));
    s = fold(s, checkin(4, "2026-07-16T00:00:04Z", 44, "K1XYZ"));
    s = fold(s, reordered(5, "2026-07-16T00:00:05Z", [44, 42, 43]));
    expect(s.roster.map((e) => e.checkInId)).toEqual([uuid(44), uuid(42), uuid(43)]);
    expect(s.lastSeq).toBe(5);
    // A reorder bumps no version and derives no correction.
    expect(s.roster.every((e) => e.version === 1)).toBe(true);
    expect(s.roster.every((e) => e.corrections.length === 0)).toBe(true);
  });

  it("roster.reordered keeps unlisted entries in order and ignores unknown ids", () => {
    let s = base();
    s = fold(s, checkin(3, "2026-07-16T00:00:03Z", 43, "N1CCK"));
    s = fold(s, checkin(4, "2026-07-16T00:00:04Z", 44, "K1XYZ"));
    // Only 43 named; 42 and 44 appended after in current order; 999 ignored.
    s = fold(s, reordered(5, "2026-07-16T00:00:05Z", [999, 43]));
    expect(s.roster.map((e) => e.checkInId)).toEqual([uuid(43), uuid(42), uuid(44)]);
  });

  it("a non-advancing roster.reordered is inert", () => {
    let s = base();
    s = fold(s, checkin(3, "2026-07-16T00:00:03Z", 43, "N1CCK"));
    expect(fold(s, reordered(3, "x", [43, 42]))).toEqual(s);
  });
});

describe("sessionReducer.fold — worked-station cursor + notes", () => {
  const base = () =>
    replay(
      [
        started(1, "2026-07-16T00:00:01Z", 14_250_000),
        checkin(2, "2026-07-16T00:00:02Z", 42, "W1AW"),
        checkin(3, "2026-07-16T00:00:03Z", 43, "N1CCK"),
      ],
      0,
    );

  it("checkin.added defaults worked to false and notes to null", () => {
    const s = base();
    expect(workedInAnyRound(s.roster[0])).toBe(false);
    expect(s.roster[0].notes).toBeNull();
    expect(s.workingCheckInId).toBeNull();
    expect(s.netNote).toBeNull();
  });

  it("station.worked-set moves the cursor to an on-roster entry", () => {
    const s = fold(base(), workedSet(4, "2026-07-16T00:00:04Z", 42));
    expect(s.workingCheckInId).toBe(uuid(42));
    expect(s.roster.every((e) => !workedInAnyRound(e))).toBe(true);
    expect(s.lastSeq).toBe(4);
  });

  it("moving the cursor marks the prior working entry worked", () => {
    let s = fold(base(), workedSet(4, "d", 42));
    s = fold(s, workedSet(5, "e", 43));
    expect(s.workingCheckInId).toBe(uuid(43));
    expect(workedInAnyRound(s.roster.find((e) => e.checkInId === uuid(42))!)).toBe(true);
    expect(workedInAnyRound(s.roster.find((e) => e.checkInId === uuid(43))!)).toBe(false);
  });

  it("station.worked-set null clears the cursor and marks the prior worked", () => {
    let s = fold(base(), workedSet(4, "d", 42));
    s = fold(s, workedSet(5, "e", null));
    expect(s.workingCheckInId).toBeNull();
    expect(workedInAnyRound(s.roster.find((e) => e.checkInId === uuid(42))!)).toBe(true);
  });

  it("an off-roster station.worked-set target is a no-op for the cursor", () => {
    let s = fold(base(), workedSet(4, "d", 42));
    s = fold(s, workedSet(5, "e", 999));
    expect(s.workingCheckInId).toBe(uuid(42));
    expect(workedInAnyRound(s.roster.find((e) => e.checkInId === uuid(42))!)).toBe(false);
    expect(s.lastSeq).toBe(5);
  });

  it("the station.worked-set case leaves a sunk entry where it was", () => {
    // The companion case. The pinned test below works B then A on a TWO-station
    // roster, where "sink the entry the cursor left" is a no-op because that
    // entry is already last — measured: mutating the case to sink left it green.
    // Three stations worked front-to-back is the smallest discriminating fixture.
    const three = replay(
      [
        started(1, "2026-07-16T00:00:01Z", 14_250_000),
        checkin(2, "2026-07-16T00:00:02Z", 42, "W1AW"),
        checkin(3, "2026-07-16T00:00:03Z", 43, "N1CCK"),
        checkin(4, "2026-07-16T00:00:04Z", 44, "K1XYZ"),
      ],
      0,
    );
    let s = fold(three, workedSet(5, "e", 42));
    s = fold(s, workedSet(6, "f", 43));
    s = fold(s, workedSet(7, "g", 44));
    expect(s.roster.map((e) => e.checkInId)).toEqual([uuid(42), uuid(43), uuid(44)]);
    expect(s.roster.map(workedInAnyRound)).toEqual([true, true, false]);
  });

  it("station.worked-set never reorders, bumps version, or derives corrections", () => {
    let s = fold(base(), workedSet(4, "d", 43));
    s = fold(s, workedSet(5, "e", 42));
    expect(s.roster.map((e) => e.checkInId)).toEqual([uuid(42), uuid(43)]);
    expect(s.roster.every((e) => e.version === 1)).toBe(true);
    expect(s.roster.every((e) => e.corrections.length === 0)).toBe(true);
  });

  it("roster.order-mode-set folds the mode REPLACE / last-write-wins", () => {
    // The ordering mode is durable session state folded from
    // its own kind, mirroring session.note-set -> netNote.
    expect(DEFAULT_SESSION_STATE.rosterOrderMode).toBe("manual");
    let s = fold(base(), orderModeSet(4, "d", "worked-sink"));
    expect(s.rosterOrderMode).toBe("worked-sink");
    s = fold(s, orderModeSet(5, "e", "manual"));
    expect(s.rosterOrderMode).toBe("manual");
  });

  it("an unknown or absent roster order mode folds to the default", () => {
    // The reducer is total. A token from a newer server, or a payload with
    // no `mode` key at all, folds to the legacy mode rather than `undefined`.
    const unknown = fold(base(), orderModeSet(4, "d", "shuffle"));
    expect(unknown.rosterOrderMode).toBe("manual");
    expect(unknown.lastSeq).toBe(4);
    const absent = fold(base(), orderModeSet(4, "d", null));
    expect(absent.rosterOrderMode).toBe("manual");
    expect(absent.lastSeq).toBe(4);
  });

  it("a public viewer's worked-sink mode SURVIVES the public roster.order-mode-set delta", () => {
    // The public snapshot carries `rosterOrderMode`, so the public fold holds
    // the mode in force. That is defeated by the very next frame unless the
    // public DELTA carries the token too: the reducer above
    // folds an absent key to `manual`, so a `{}` public payload would silently
    // overwrite the correct snapshot value while the server kept sinking.
    //
    // The payload below is the PUBLIC projection the backend emits, pinned on
    // the Rust side by `ws::protocol::tests::
    // public_roster_order_mode_set_carries_the_mode_and_nothing_else` — the two
    // ends are asserted independently, and this fixture mirrors that test, not
    // the reducer's own wishes. (At `4ae0239` the projection was `{}`, and this
    // test went red against it.)
    const publicViewer = { ...base(), rosterOrderMode: "worked-sink" as const };
    const publicPayload = { mode: "worked-sink" };
    const after = fold(publicViewer, {
      seq: 4,
      kind: "roster.order-mode-set",
      at: "d",
      payload: publicPayload,
    } as unknown as WireEvent);
    expect(after.rosterOrderMode).toBe("worked-sink");
    expect(after.lastSeq).toBe(4);
  });

  it("the roster order mode never reorders the roster in the reducer", () => {
    // The mirror: the field is INERT in the fold — no arm reads it and no
    // arm sorts, so the order only ever moves on a recorded permutation.
    let s = fold(base(), orderModeSet(4, "d", "worked-sink"));
    s = fold(s, workedSet(5, "e", 42));
    s = fold(s, workedSet(6, "f", 43));
    expect(s.roster.map((e) => e.checkInId)).toEqual([uuid(42), uuid(43)]);
    expect(workedInAnyRound(s.roster.find((e) => e.checkInId === uuid(42))!)).toBe(true);
  });

  it("removing the working entry clears the cursor", () => {
    let s = fold(base(), workedSet(4, "d", 42));
    s = fold(s, removed(5, "e", 42));
    expect(s.workingCheckInId).toBeNull();
  });

  it("session.closed clears a lingering working cursor", () => {
    // Review finding: a closed session accepts no further station.worked-set
    // events, so a station left "currently working" at close time would
    // otherwise linger as the cursor forever — mirrors the Rust fold's
    // session_closed_clears_a_lingering_working_cursor test byte-for-byte.
    let s = fold(base(), workedSet(4, "d", 42));
    s = fold(s, closed(5, "e"));
    expect(s.workingCheckInId).toBeNull();
    expect(s.lifecycle).toBe("closed");
  });

  it("a non-advancing station.worked-set is inert", () => {
    const s = fold(base(), workedSet(4, "d", 42));
    expect(fold(s, workedSet(4, "z", null))).toEqual(s);
  });

  it("session.note-set sets and clears the net note", () => {
    let s = fold(base(), noteSet(4, "d", "Weekly traffic net"));
    expect(s.netNote).toBe("Weekly traffic net");
    s = fold(s, noteSet(5, "e", "Net closing"));
    expect(s.netNote).toBe("Net closing");
    s = fold(s, noteSet(6, "f", null));
    expect(s.netNote).toBeNull();
  });

  it("checkin.updated replaces notes and derives NO notes correction", () => {
    const s = fold(
      base(),
      updated(4, "2026-07-16T00:00:04Z", 42, {
        callsign: "W1AW",
        notes: "handling traffic",
      } as never),
    );
    expect(s.roster[0].notes).toBe("handling traffic");
    expect(s.roster[0].corrections.some((c) => (c.field as string) === "notes")).toBe(false);
    expect(s.roster[0].version).toBe(2);
  });

  it("rounds are repeatable without losing prior notes (multi-pass)", () => {
    let s = base();
    s = fold(s, workedSet(4, "d", 42));
    // A single edit setting the note (the modal sends the full field set).
    s = fold(s, updated(5, "e", 42, { callsign: "W1AW", notes: "passing NTS" } as never));
    s = fold(s, workedSet(6, "f", 43));
    // Round 2: revisit 42.
    s = fold(s, workedSet(7, "g", 42));
    expect(s.workingCheckInId).toBe(uuid(42));
    // The round-1 note survives untouched by later cursor moves.
    expect(s.roster.find((e) => e.checkInId === uuid(42))!.notes).toBe("passing NTS");
    // 43 was left behind, so it is worked.
    expect(workedInAnyRound(s.roster.find((e) => e.checkInId === uuid(43))!)).toBe(true);
  });
});

describe("control-status axis", () => {
  const stalled = (seq: number, at: string): WireEvent => ({
    seq,
    kind: "ncs.stalled",
    at,
    payload: {},
  });
  const resumed = (seq: number, at: string): WireEvent => ({
    seq,
    kind: "ncs.resumed",
    at,
    payload: {},
  });
  const handedOff = (seq: number, at: string, newNcs: number | null): WireEvent => ({
    seq,
    kind: "control.handed-off",
    actorId: uuid(300),
    at,
    payload: newNcs === null ? {} : { newNcsAccountId: uuid(newNcs) },
  });

  it("defaults to active with no active NCS before any event", () => {
    expect(DEFAULT_SESSION_STATE.controlState).toBe("active");
    expect(DEFAULT_SESSION_STATE.activeNcsAccountId).toBeNull();
    expect(DEFAULT_SESSION_STATE.stalledAt).toBeNull();
  });

  it("session.started seeds the starter as the active NCS", () => {
    const s = replay([started(1, "2026-07-17T00:00:00Z", 14_250_000)], 0);
    expect(s.activeNcsAccountId).toBe(uuid(100));
    expect(s.controlState).toBe("active");
    // Lifecycle axis unaffected by the control fields.
    expect(s.lifecycle).toBe("live");
  });

  it("ncs.stalled moves control to stalled and stamps the instant, lifecycle untouched", () => {
    const s = replay(
      [started(1, "2026-07-17T00:00:00Z", 14_250_000), stalled(2, "2026-07-17T00:01:30Z")],
      0,
    );
    expect(s.controlState).toBe("stalled");
    expect(s.stalledAt).toBe("2026-07-17T00:01:30Z");
    expect(s.lifecycle).toBe("live");
    expect(s.activeNcsAccountId).toBe(uuid(100));
  });

  it("ncs.resumed returns to active under the same NCS and clears the instant", () => {
    const s = replay(
      [
        started(1, "2026-07-17T00:00:00Z", 14_250_000),
        stalled(2, "2026-07-17T00:01:30Z"),
        resumed(3, "2026-07-17T00:02:00Z"),
      ],
      0,
    );
    expect(s.controlState).toBe("active");
    expect(s.stalledAt).toBeNull();
    expect(s.activeNcsAccountId).toBe(uuid(100));
  });

  it("session.started after a stall returns control to active", () => {
    // No command writes this order, but the fold projects any.
    const stalledFirst = fold(DEFAULT_SESSION_STATE, stalled(1, "2026-07-17T00:01:30Z"));
    expect(stalledFirst.controlState).toBe("stalled");
    expect(stalledFirst.stalledAt).toBe("2026-07-17T00:01:30Z");
    const s = fold(stalledFirst, started(2, "2026-07-17T00:02:00Z", 14_250_000));
    expect(s.controlState).toBe("active");
    expect(s.stalledAt).toBeNull();
  });

  it("control.handed-off moves the active NCS and returns to active", () => {
    const s = replay(
      [
        started(1, "2026-07-17T00:00:00Z", 14_250_000),
        stalled(2, "2026-07-17T00:01:30Z"),
        handedOff(3, "2026-07-17T00:02:00Z", 555),
      ],
      0,
    );
    expect(s.activeNcsAccountId).toBe(uuid(555));
    expect(s.controlState).toBe("active");
    expect(s.stalledAt).toBeNull();
  });

  it("a redacted public control.handed-off (no newNcsAccountId) folds active with null NCS", () => {
    const s = replay(
      [
        started(1, "2026-07-17T00:00:00Z", 14_250_000),
        stalled(2, "2026-07-17T00:01:30Z"),
        handedOff(3, "2026-07-17T00:02:00Z", null),
      ],
      0,
    );
    expect(s.controlState).toBe("active");
    expect(s.activeNcsAccountId).toBeNull();
  });

  it("closing a stalled session resets the control axis to inert defaults", () => {
    const s = replay(
      [
        started(1, "2026-07-17T00:00:00Z", 14_250_000),
        stalled(2, "2026-07-17T00:01:30Z"),
        closed(3, "2026-07-17T00:15:00Z"),
      ],
      0,
    );
    expect(s.lifecycle).toBe("closed");
    expect(s.controlState).toBe("active");
    expect(s.stalledAt).toBeNull();
  });

  it("a non-advancing seq is inert for the control kinds", () => {
    const base = replay(
      [started(1, "2026-07-17T00:00:00Z", 14_250_000), stalled(2, "2026-07-17T00:01:30Z")],
      0,
    );
    // seq <= lastSeq: absorbed as a no-op (same reference).
    expect(fold(base, resumed(2, "2026-07-17T09:99:99Z"))).toBe(base);
  });
});

describe("`via` — which way in a station came in on", () => {
  const echolink = {
    id: "00000000-0000-0000-0000-0000000016e1",
    position: 1,
    kind: "echolink",
    plannedFrequencyHz: null,
    band: null,
    mode: null,
    repeaterOffsetHz: null,
    toneMode: null,
    toneValue: null,
    node: "12345",
    reflector: null,
    network: null,
    talkgroup: null,
    label: null,
    detail: null,
  };
  // The reducer resolves a `via` LABEL against `state.connections`, which the
  // snapshot seeds — so these tests seed it the same way the socket does.
  const seeded = {
    ...DEFAULT_SESSION_STATE,
    connections: [hfWay(), echolink],
  };

  function addedWithVia(seq: number, at: string, id: number, via: ViaWire): WireEvent {
    return {
      seq,
      kind: "checkin.added",
      actorId: uuid(200),
      at,
      payload: { checkInId: uuid(id), callsign: "W1AW", via },
    };
  }

  it("folds a via captured at add onto the roster row", () => {
    const state = fold(
      seeded,
      addedWithVia(1, "2026-08-30T00:00:00Z", 42, {
        kind: "connection",
        connectionId: echolink.id,
      }),
    );
    expect(state.roster[0].via).toEqual({
      kind: "connection",
      connectionId: echolink.id,
    });
  });

  it("folds an add with no via key to null — nobody recorded it", () => {
    const state = fold(seeded, checkin(1, "2026-08-30T00:00:00Z", 42, "W1AW"));
    expect(state.roster[0].via).toBeNull();
  });

  it("derives a via correction whose from/to are LABELS, never ids", () => {
    let state = fold(
      seeded,
      addedWithVia(1, "2026-08-30T00:00:00Z", 42, {
        kind: "connection",
        connectionId: hfWay().id,
      }),
    );
    state = fold(
      state,
      updated(2, "2026-08-30T00:01:00Z", 42, {
        callsign: "W1AW",
        via: { kind: "connection", connectionId: echolink.id },
      }),
    );
    const correction = state.roster[0].corrections.find((c) => c.field === "via");
    expect(correction).toBeDefined();
    expect(correction?.from).toBe("HF — 14.230 MHz");
    expect(correction?.to).toBe("EchoLink — 12345");
    expect(correction?.from).not.toContain(hfWay().id);
    expect(correction?.to).not.toContain(echolink.id);
  });

  it("carries the STRUCTURED via on the correction so a surface can re-resolve it", () => {
    // The fold-time labels are a snapshot; the structured values are the
    // authority. Without them the browser freezes a label the server resolves at
    // projection time, and after a mid-session QSY the live socket and a reload
    // show different text for the SAME past event.
    let state = fold(
      seeded,
      addedWithVia(1, "2026-08-30T00:00:00Z", 42, {
        kind: "connection",
        connectionId: hfWay().id,
      }),
    );
    state = fold(
      state,
      updated(2, "2026-08-30T00:01:00Z", 42, {
        callsign: "W1AW",
        via: { kind: "connection", connectionId: echolink.id },
      }),
    );
    const correction = state.roster[0].corrections.find((c) => c.field === "via");
    expect(correction?.fromVia).toEqual({
      kind: "connection",
      connectionId: hfWay().id,
    });
    expect(correction?.toVia).toEqual({
      kind: "connection",
      connectionId: echolink.id,
    });
  });

  it("re-labels a via correction after a mid-session QSY rather than freezing it", () => {
    let state = fold(
      seeded,
      addedWithVia(1, "2026-08-30T00:00:00Z", 42, {
        kind: "connection",
        connectionId: echolink.id,
      }),
    );
    state = fold(
      state,
      updated(2, "2026-08-30T00:01:00Z", 42, {
        callsign: "W1AW",
        via: { kind: "connection", connectionId: hfWay().id },
      }),
    );
    // The net moves. `buildRoster` is where a row is rendered, and it resolves
    // the correction's two sides against the connection set as it stands NOW.
    const moved = [hfWay(14_250_000), echolink];
    const rows = buildRoster(
      state.roster,
      new Map(),
      new Map(),
      null,
      Date.now(),
      null,
      moved,
    );
    const correction = rows[0].corrections.find((c) => c.field === "via");
    expect(correction?.to).toBe("HF — 14.250 MHz");
    expect(correction?.from).toBe("EchoLink — 12345");
  });

  it("round-trips a free-text via through from/to byte for byte", () => {
    let state = fold(
      seeded,
      addedWithVia(1, "2026-08-30T00:00:00Z", 42, {
        kind: "unlisted",
        text: "Bill's phone patch — 2m simplex",
      }),
    );
    state = fold(
      state,
      updated(2, "2026-08-30T00:01:00Z", 42, { callsign: "W1AW" }),
    );
    const correction = state.roster[0].corrections.find((c) => c.field === "via");
    expect(correction?.from).toBe("Bill's phone patch — 2m simplex");
    expect(correction?.to).toBeNull();
    expect(state.roster[0].via).toBeNull();
  });

  it("annotates via AFTER the eight fields that shipped before it, mirroring the Rust fold", () => {
    let state = fold(
      seeded,
      addedWithVia(1, "2026-08-30T00:00:00Z", 42, {
        kind: "connection",
        connectionId: hfWay().id,
      }),
    );
    state = fold(
      state,
      updated(2, "2026-08-30T00:01:00Z", 42, {
        callsign: "W1ABC",
        via: { kind: "connection", connectionId: echolink.id },
      }),
    );
    expect(state.roster[0].corrections.map((c) => c.field)).toEqual([
      "callsign",
      "via",
    ]);
  });

  it("derives no via correction when the edit leaves it alone", () => {
    let state = fold(
      seeded,
      addedWithVia(1, "2026-08-30T00:00:00Z", 42, {
        kind: "unlisted",
        text: "phone patch",
      }),
    );
    state = fold(
      state,
      updated(2, "2026-08-30T00:01:00Z", 42, {
        callsign: "W1AW",
        via: { kind: "unlisted", text: "phone patch" },
      }),
    );
    expect(state.roster[0].corrections.some((c) => c.field === "via")).toBe(false);
  });
});

describe("`addedByCallsign` — WHO logged a staff-entered check-in", () => {
  it("folds the logging operator's callsign from the owner add onto the roster row", () => {
    const state = fold(DEFAULT_SESSION_STATE, {
      seq: 1,
      kind: "checkin.added",
      actorId: uuid(200),
      at: "2026-09-02T00:00:00Z",
      payload: { checkInId: uuid(1), callsign: "W1AW", source: "staff", addedByCallsign: "K0LOG" },
    } as unknown as WireEvent);
    expect(state.roster[0].addedByCallsign).toBe("K0LOG");
  });

  it("folds an add with no addedByCallsign key, a public one included, to null", () => {
    const state = fold(DEFAULT_SESSION_STATE, checkin(1, "2026-09-02T00:00:00Z", 1, "W1AW"));
    expect(state.roster[0].addedByCallsign).toBeNull();
  });
});

describe("`relayedBy` — WHO passed a station's traffic", () => {
  function addedRelayed(seq: number, id: number, relayedBy: string): WireEvent {
    return {
      seq,
      kind: "checkin.added",
      actorId: null,
      at: "2026-09-02T00:00:00Z",
      payload: { checkInId: uuid(id), callsign: "W1AW", relayedBy },
    } as unknown as WireEvent;
  }

  it("folds a relaying station captured at add onto the roster row", () => {
    const state = fold(DEFAULT_SESSION_STATE, addedRelayed(1, 1, "W3REL"));
    expect(state.roster[0].relayedBy).toBe("W3REL");
  });

  it("folds an add with no relayedBy key to null — not relayed", () => {
    const state = fold(DEFAULT_SESSION_STATE, checkin(1, "2026-09-02T00:00:00Z", 1, "W1AW"));
    expect(state.roster[0].relayedBy).toBeNull();
  });

  it("keeps the way in and the relaying station independent in both directions", () => {
    // The failure ruling #6 exists to prevent: the two facts sharing one field
    // and becoming ambiguous the first time they differ.
    const state = fold(DEFAULT_SESSION_STATE, {
      seq: 1,
      kind: "checkin.added",
      actorId: null,
      at: "2026-09-02T00:00:00Z",
      payload: {
        checkInId: uuid(1),
        callsign: "W1AW",
        via: { kind: "unlisted", text: "Bill's phone patch" },
        relayedBy: "W3REL",
      },
    } as unknown as WireEvent);
    expect(state.roster[0].via).toEqual({ kind: "unlisted", text: "Bill's phone patch" });
    expect(state.roster[0].relayedBy).toBe("W3REL");
  });

  it("derives a relayedBy correction when an edit changes it, after the via one", () => {
    // The derived ORDER mirrors the Rust fold byte-for-byte: `relayedBy`
    // annotates LAST, after `via`, which annotates after the eight before it.
    const state = [
      addedRelayed(1, 1, "W1ABC"),
      {
        seq: 2,
        kind: "checkin.updated",
        actorId: null,
        at: "2026-09-02T00:01:00Z",
        payload: {
          checkInId: uuid(1),
          callsign: "W1AW",
          via: { kind: "unlisted", text: "a phone patch" },
          relayedBy: "W1ABD",
        },
      } as unknown as WireEvent,
    ].reduce(fold, DEFAULT_SESSION_STATE);
    const fields = state.roster[0].corrections.map((c) => c.field);
    expect(fields).toEqual(["via", "relayedBy"]);
    const correction = state.roster[0].corrections.find((c) => c.field === "relayedBy");
    expect(correction?.from).toBe("W1ABC");
    expect(correction?.to).toBe("W1ABD");
    expect(state.roster[0].relayedBy).toBe("W1ABD");
  });

  it("treats a cleared relayedBy as a correction with no `to` side", () => {
    const state = [
      addedRelayed(1, 1, "W3REL"),
      {
        seq: 2,
        kind: "checkin.updated",
        actorId: null,
        at: "2026-09-02T00:01:00Z",
        payload: { checkInId: uuid(1), callsign: "W1AW" },
      } as unknown as WireEvent,
    ].reduce(fold, DEFAULT_SESSION_STATE);
    const correction = state.roster[0].corrections.find((c) => c.field === "relayedBy");
    expect(correction?.from).toBe("W3REL");
    expect(correction?.to).toBeNull();
    expect(state.roster[0].relayedBy).toBeNull();
  });
});

describe("sessionReducer.fold — outcomes and the cursor are separate facts", () => {
  const worked: StationOutcome = { kind: "worked" };
  const noAnswer = (attempts: number): StationOutcome => ({ kind: "no-answer", attempts });

  function outcomeSet(seq: number, id: number, outcome: StationOutcome | null): WireEvent {
    return {
      seq,
      kind: "station.outcome-set",
      actorId: uuid(300),
      at: `t${seq}`,
      payload: {
        checkInId: uuid(id),
        outcome: outcome === null ? "none" : outcome.kind,
        attempts: outcome?.kind === "no-answer" ? outcome.attempts : 0,
      },
    };
  }

  function cursorMoved(seq: number, id: number | null): WireEvent {
    return {
      seq,
      kind: "cursor.moved",
      actorId: uuid(300),
      at: `t${seq}`,
      payload: { checkInId: id === null ? null : uuid(id) },
    };
  }

  const twoOnTheRoster = (): SessionState =>
    replay([started(1, "a", 0), checkin(2, "b", 42, "W1AW"), checkin(3, "c", 43, "N1CCK")], 0);

  const outcomeOf = (state: SessionState, id: number): StationOutcome | null | undefined =>
    state.roster.find((e) => e.checkInId === uuid(id))?.outcome;

  const withoutLastSeq = ({ lastSeq: _cursor, ...rest }: SessionState) => rest;

  it("derives worked from this round's outcome or any earlier round's", () => {
    const cases: [StationOutcome | null, OutcomeHistoryItem[], boolean][] = [
      [null, [], false],
      [worked, [], true],
      [noAnswer(2), [], false],
      [null, [{ round: 1, outcome: noAnswer(1) }], false],
      [null, [{ round: 1, outcome: worked }], true],
      [noAnswer(2), [{ round: 1, outcome: worked }], true],
      [
        noAnswer(2),
        [
          { round: 1, outcome: noAnswer(1) },
          { round: 2, outcome: noAnswer(3) },
        ],
        false,
      ],
      [
        null,
        [
          { round: 1, outcome: noAnswer(1) },
          { round: 2, outcome: worked },
        ],
        true,
      ],
    ];
    expect(
      cases.map(([outcome, outcomeHistory]) => workedInAnyRound({ outcome, outcomeHistory })),
    ).toEqual(cases.map(([, , expected]) => expected));
  });

  it("parses the wire's outcome tokens into the fold's value", () => {
    expect(outcomeFromWire("worked", 0)).toEqual(worked);
    expect(outcomeFromWire("no-answer", 2)).toEqual(noAnswer(2));
    expect(outcomeFromWire("none", 0)).toBeNull();
    expect(outcomeFromWire(undefined, undefined)).toBeNull();
  });

  it("checkin.added starts an entry with no outcome", () => {
    expect(outcomeOf(twoOnTheRoster(), 42)).toBeNull();
  });

  it("station.outcome-set stores the outcome it carries, whatever was there", () => {
    const cases: [StationOutcome | null, StationOutcome | null][] = [
      [null, worked],
      [worked, noAnswer(1)],
      [noAnswer(3), noAnswer(1)],
      [noAnswer(1), noAnswer(2)],
      [worked, null],
      [noAnswer(2), null],
    ];
    for (const [before, after] of cases) {
      let s = twoOnTheRoster();
      if (before !== null) {
        s = fold(s, outcomeSet(4, 42, before));
      }
      s = fold(s, outcomeSet(5, 42, after));
      expect(outcomeOf(s, 42)).toEqual(after);
      expect(outcomeOf(s, 43)).toBeNull();
    }
  });

  it("station.outcome-set moves no cursor, reorders nothing and bumps no version", () => {
    const before = fold(twoOnTheRoster(), workedSet(4, "d", 43));
    const after = fold(before, outcomeSet(5, 42, noAnswer(1)));
    expect(after.workingCheckInId).toBe(before.workingCheckInId);
    expect(after.roster.map((e) => [e.checkInId, e.version, e.corrections])).toEqual(
      before.roster.map((e) => [e.checkInId, e.version, e.corrections]),
    );
  });

  it("station.outcome-set on an off-roster id changes nothing but the cursor seq", () => {
    const before = twoOnTheRoster();
    const after = fold(before, outcomeSet(4, 999, worked));
    expect(withoutLastSeq(after)).toEqual(withoutLastSeq(before));
    expect(after.lastSeq).toBe(4);
  });

  it("the public station.outcome-set payload, which carries nothing, is an advancing no-op", () => {
    const before = twoOnTheRoster();
    const publicDelta: WireEvent = {
      seq: 4,
      kind: "station.outcome-set",
      at: "t4",
      payload: {},
    };
    const after = fold(before, publicDelta);
    expect(withoutLastSeq(after)).toEqual(withoutLastSeq(before));
    expect(after.lastSeq).toBe(4);
  });

  it("cursor.moved moves the cursor and marks neither end", () => {
    let s = fold(twoOnTheRoster(), cursorMoved(4, 42));
    s = fold(s, cursorMoved(5, 43));
    expect(s.workingCheckInId).toBe(uuid(43));
    expect(outcomeOf(s, 42)).toBeNull();
    expect(outcomeOf(s, 43)).toBeNull();
  });

  it("cursor.moved to null clears the cursor and marks nothing", () => {
    let s = fold(twoOnTheRoster(), cursorMoved(4, 43));
    s = fold(s, cursorMoved(5, null));
    expect(s.workingCheckInId).toBeNull();
    expect(outcomeOf(s, 43)).toBeNull();
  });

  it("cursor.moved leaves the outcome of the entry it leaves as it was", () => {
    let s = fold(twoOnTheRoster(), cursorMoved(4, 42));
    s = fold(s, outcomeSet(5, 42, noAnswer(1)));
    s = fold(s, cursorMoved(6, 43));
    expect(outcomeOf(s, 42)).toEqual(noAnswer(1));
  });

  it("cursor.moved to the current cursor moves only the roll seq", () => {
    const before = fold(twoOnTheRoster(), cursorMoved(4, 42));
    const after = fold(before, cursorMoved(5, 42));
    // The write applied, so the stale-check token moves even though the cursor
    // did not, as in the Rust fold.
    expect(after.rollSeq).toBe(5);
    expect({ ...withoutLastSeq(after), rollSeq: before.rollSeq }).toEqual(withoutLastSeq(before));
  });

  it("cursor.moved to an off-roster or removed id leaves the cursor", () => {
    let s = fold(twoOnTheRoster(), cursorMoved(4, 42));
    s = fold(s, cursorMoved(5, 999));
    expect(s.workingCheckInId).toBe(uuid(42));
    s = fold(s, removed(6, "f", 43));
    s = fold(s, cursorMoved(7, 43));
    expect(s.workingCheckInId).toBe(uuid(42));
  });

  it("station.worked-set records a no-answer it moves off as worked, and leaves one it moves onto", () => {
    let s = fold(twoOnTheRoster(), workedSet(4, "d", 42));
    s = fold(s, outcomeSet(5, 42, noAnswer(1)));
    s = fold(s, outcomeSet(6, 43, noAnswer(2)));
    s = fold(s, workedSet(7, "g", 43));
    expect(outcomeOf(s, 42)).toEqual(worked);
    expect(outcomeOf(s, 43)).toEqual(noAnswer(2));
    s = fold(s, workedSet(8, "h", null));
    expect(outcomeOf(s, 43)).toEqual(worked);
  });

  it("both kinds fold on a closed session, and closing leaves every outcome alone", () => {
    let s = fold(twoOnTheRoster(), outcomeSet(4, 42, noAnswer(1)));
    s = fold(s, closed(5, "e"));
    expect(outcomeOf(s, 42)).toEqual(noAnswer(1));
    s = fold(s, outcomeSet(6, 43, worked));
    s = fold(s, cursorMoved(7, 42));
    expect(s.lifecycle).toBe("closed");
    expect(outcomeOf(s, 43)).toEqual(worked);
    expect(s.workingCheckInId).toBe(uuid(42));
  });
});

describe("sessionReducer.fold — rounds are explicit and keep their history", () => {
  const worked: StationOutcome = { kind: "worked" };
  const noAnswer = (attempts: number): StationOutcome => ({ kind: "no-answer", attempts });
  const U32_MAX = 4_294_967_295;

  function outcomeSet(seq: number, id: number, outcome: StationOutcome | null): WireEvent {
    return {
      seq,
      kind: "station.outcome-set",
      actorId: uuid(300),
      at: `t${seq}`,
      payload: {
        checkInId: uuid(id),
        outcome: outcome === null ? "none" : outcome.kind,
        attempts: outcome?.kind === "no-answer" ? outcome.attempts : 0,
      },
    };
  }

  function cursorMoved(seq: number, id: number): WireEvent {
    return {
      seq,
      kind: "cursor.moved",
      actorId: uuid(300),
      at: `t${seq}`,
      payload: { checkInId: uuid(id) },
    };
  }

  function roundStarted(seq: number, round: number): WireEvent {
    return { seq, kind: "round.started", actorId: uuid(300), at: `t${seq}`, payload: { round } };
  }

  // One worked, one a no-answer, one uncalled, and the cursor on the uncalled
  // one: everything an applied round start moves.
  const aRoundInProgress = (): SessionState =>
    replay(
      [
        started(1, "a", 0),
        checkin(2, "b", 42, "W1AW"),
        checkin(3, "c", 43, "N1CCK"),
        checkin(4, "d", 44, "K1XYZ"),
        outcomeSet(5, 42, worked),
        outcomeSet(6, 43, noAnswer(2)),
        cursorMoved(7, 44),
      ],
      0,
    );

  const entryOf = (state: SessionState, id: number) => {
    const entry = state.roster.find((e) => e.checkInId === uuid(id));
    if (entry === undefined) {
      throw new Error(`entry ${id} is not on the roster`);
    }
    return entry;
  };

  const withoutLastSeq = ({ lastSeq: _cursor, ...rest }: SessionState) => rest;

  function expectIgnored(before: SessionState, event: WireEvent): void {
    const after = fold(before, event);
    expect(after.lastSeq).toBe(event.seq);
    expect(withoutLastSeq(after)).toEqual(withoutLastSeq(before));
  }

  it("a session with no round started is in round one", () => {
    expect(DEFAULT_SESSION_STATE.round).toBe(1);
    expect(aRoundInProgress().round).toBe(1);
  });

  it("an applied round start moves each outcome into history, tagged with the round that ended", () => {
    const s = fold(aRoundInProgress(), roundStarted(8, 2));
    expect(entryOf(s, 42).outcomeHistory).toEqual([{ round: 1, outcome: worked }]);
    expect(entryOf(s, 43).outcomeHistory).toEqual([{ round: 1, outcome: noAnswer(2) }]);
    expect(entryOf(s, 44).outcomeHistory).toEqual([]);
    expect([42, 43, 44].map((id) => entryOf(s, id).outcome)).toEqual([null, null, null]);
    expect(s.workingCheckInId).toBeNull();
    expect(s.round).toBe(2);
  });

  it("an applied round start bumps no version, derives nothing, reorders nothing and keeps the lifecycle", () => {
    const before = aRoundInProgress();
    const after = fold(before, roundStarted(8, 2));
    expect(after.roster.map((e) => [e.checkInId, e.version, e.corrections])).toEqual(
      before.roster.map((e) => [e.checkInId, e.version, e.corrections]),
    );
    expect(after.lifecycle).toBe(before.lifecycle);
  });

  it("a second round start appends to history in round order", () => {
    let s = fold(aRoundInProgress(), roundStarted(8, 2));
    s = fold(s, outcomeSet(9, 43, worked));
    s = fold(s, outcomeSet(10, 44, noAnswer(1)));
    s = fold(s, roundStarted(11, 3));
    expect(entryOf(s, 42).outcomeHistory).toEqual([{ round: 1, outcome: worked }]);
    expect(entryOf(s, 43).outcomeHistory).toEqual([
      { round: 1, outcome: noAnswer(2) },
      { round: 2, outcome: worked },
    ]);
    expect(entryOf(s, 44).outcomeHistory).toEqual([{ round: 2, outcome: noAnswer(1) }]);
    expect(s.round).toBe(3);
  });

  it("worked survives the reset, and a no-answer history alone is not worked", () => {
    const s = fold(aRoundInProgress(), roundStarted(8, 2));
    expect([42, 43, 44].map((id) => workedInAnyRound(entryOf(s, id)))).toEqual([
      true,
      false,
      false,
    ]);
  });

  it("a round start naming round zero, one, a skip or the top of the range is ignored", () => {
    for (const round of [0, 1, 3, U32_MAX]) {
      expectIgnored(aRoundInProgress(), roundStarted(8, round));
    }
  });

  it("a repeat of the current round or a skip past the next is ignored", () => {
    let s = fold(aRoundInProgress(), roundStarted(8, 2));
    s = fold(s, outcomeSet(9, 42, worked));
    s = fold(s, cursorMoved(10, 43));
    expect(s.round).toBe(2);
    expectIgnored(s, roundStarted(11, 2));
    expectIgnored(s, roundStarted(11, 4));
  });

  it("the public round.started payload, which carries nothing, is an advancing no-op", () => {
    const publicDelta: WireEvent = { seq: 8, kind: "round.started", at: "t8", payload: {} };
    expectIgnored(aRoundInProgress(), publicDelta);
  });
});

describe("sessionReducer.fold — the roll seq moves exactly when a roll-call case applies", () => {
  function outcomeSet(seq: number, id: number, outcome: "worked" | "none"): WireEvent {
    return {
      seq,
      kind: "station.outcome-set",
      actorId: uuid(300),
      at: `t${seq}`,
      payload: { checkInId: uuid(id), outcome, attempts: 0 },
    };
  }

  function cursorMoved(seq: number, id: number | null): WireEvent {
    return {
      seq,
      kind: "cursor.moved",
      actorId: uuid(300),
      at: `t${seq}`,
      payload: { checkInId: id === null ? null : uuid(id) },
    };
  }

  function roundStarted(seq: number, round: number): WireEvent {
    return { seq, kind: "round.started", actorId: uuid(300), at: `t${seq}`, payload: { round } };
  }

  // Ends with an applied cursor.moved at seq 5, so the roll seq is 5.
  const working = (): SessionState =>
    replay(
      [
        started(1, "a", 0),
        checkin(2, "b", 42, "W1AW"),
        checkin(3, "c", 43, "N1CCK"),
        checkin(4, "d", 44, "K1XYZ"),
        cursorMoved(5, 44),
      ],
      0,
    );

  it("starts at zero", () => {
    expect(DEFAULT_SESSION_STATE.rollSeq).toBe(0);
    expect(replay([started(1, "a", 0), checkin(2, "b", 42, "W1AW")], 0).rollSeq).toBe(0);
  });

  it("moves to the event's seq for each roll kind whose case applies", () => {
    for (const event of [
      workedSet(20, "t", 42),
      workedSet(20, "t", null),
      outcomeSet(20, 43, "worked"),
      outcomeSet(20, 42, "none"),
      cursorMoved(20, 43),
      cursorMoved(20, null),
      cursorMoved(20, 44),
      roundStarted(20, 2),
    ]) {
      expect(fold(working(), event).rollSeq, event.kind).toBe(20);
    }
  });

  it("stays put for a roll kind its case ignores, including a public payload", () => {
    for (const event of [
      workedSet(20, "t", 999),
      outcomeSet(20, 999, "worked"),
      cursorMoved(20, 999),
      roundStarted(20, 3),
      roundStarted(20, 1),
      { seq: 20, kind: "station.outcome-set", at: "t", payload: {} } as WireEvent,
      { seq: 20, kind: "round.started", at: "t", payload: {} } as WireEvent,
    ]) {
      expect(fold(working(), event).rollSeq, event.kind).toBe(5);
    }
  });

  it("stays put when removing the working entry clears the cursor", () => {
    const s = fold(working(), removed(20, "t", 44));
    expect(s.workingCheckInId).toBeNull();
    expect(s.rollSeq).toBe(5);
  });

  it("stays put for a close, a check-in and a net note", () => {
    for (const event of [
      closed(20, "t"),
      checkin(20, "t", 45, "N1XYZ"),
      noteSet(20, "t", "net note"),
    ]) {
      expect(fold(working(), event).rollSeq, event.kind).toBe(5);
    }
  });
});

describe("the arrangement and the order seq", () => {
  const outcomeSet = (seq: number, id: number, outcome: "worked"): WireEvent => ({
    seq,
    kind: "station.outcome-set",
    at: "t",
    payload: { checkInId: uuid(id), outcome, attempts: 0 },
  });
  const cursorMoved = (seq: number, id: number): WireEvent => ({
    seq,
    kind: "cursor.moved",
    at: "t",
    payload: { checkInId: uuid(id) },
  });
  const roundStarted = (seq: number, round: number): WireEvent => ({
    seq,
    kind: "round.started",
    at: "t",
    payload: { round },
  });

  function arranged(seq: number, order: number[], byNcs?: boolean): WireEvent {
    const payload = byNcs === undefined
      ? { order: order.map(uuid) }
      : { order: order.map(uuid), arranged: byNcs };
    return { seq, kind: "roster.arranged", actorId: uuid(300), at: "t", payload };
  }

  // Live; stations 1, 2, 3 in check-in order; the last add is seq 4.
  const three = (): SessionState =>
    replay(
      [
        started(1, "a", 0),
        checkin(2, "b", 1, "W1AAA"),
        checkin(3, "c", 2, "W2BBB"),
        checkin(4, "d", 3, "W3CCC"),
      ],
      0,
    );

  const base = (s: SessionState): string[] => s.roster.map((e) => e.checkInId);

  it("sets the base order and marks it arranged, and a precedence arrangement clears it", () => {
    const s = fold(three(), arranged(5, [3, 1, 2], true));
    expect(base(s)).toEqual([3, 1, 2].map(uuid));
    expect(s.arranged).toBe(true);
    const cleared = fold(s, arranged(6, [1, 2, 3], false));
    expect(base(cleared)).toEqual([1, 2, 3].map(uuid));
    expect(cleared.arranged).toBe(false);
  });

  it("folds an arrangement as totally as a reorder", () => {
    for (const order of [[3, 99, 1], [2], [], [99]]) {
      expect(fold(three(), arranged(5, order, true)).roster).toEqual(
        fold(three(), reordered(5, "t", order)).roster,
      );
    }
  });

  it("applies a public-shaped arrangement's order and leaves the flag alone", () => {
    const s = fold(three(), arranged(5, [3, 1, 2]));
    expect(base(s)).toEqual([3, 1, 2].map(uuid));
    expect(s.arranged).toBe(false);
    const kept = fold(fold(three(), arranged(5, [2, 1, 3], true)), arranged(6, [1, 2, 3]));
    expect(kept.arranged).toBe(true);
  });

  it("keeps the flag through a reorder, a check-in, a removal, the mode, a round and close", () => {
    const s = fold(three(), arranged(5, [3, 1, 2], true));
    for (const event of [
      reordered(6, "t", [2, 3, 1]),
      checkin(6, "t", 4, "N4DDD"),
      removed(6, "t", 1),
      removed(6, "t", 99),
      orderModeSet(6, "t", "worked-sink"),
      roundStarted(6, 2),
      closed(6, "t"),
    ]) {
      expect(fold(s, event).arranged, event.kind).toBe(true);
    }
    const joined = fold(s, checkin(6, "t", 4, "N4DDD"));
    expect(base(joined)).toEqual([3, 1, 2, 4].map(uuid));
    expect(fold(three(), reordered(6, "t", [3, 2, 1])).arranged).toBe(false);
  });

  it("moves the order seq on every change to membership or order", () => {
    expect(DEFAULT_SESSION_STATE.orderSeq).toBe(0);
    expect(three().orderSeq).toBe(4);
    for (const event of [
      checkin(20, "t", 4, "N4DDD"),
      removed(20, "t", 2),
      arranged(20, [3, 1, 2], true),
      arranged(20, [1, 2, 3], false),
      arranged(20, [1, 2, 3], true),
      arranged(20, [2, 1, 3]),
      reordered(20, "t", [2, 1, 3]),
      reordered(20, "t", [1, 2, 3]),
    ]) {
      expect(fold(three(), event).orderSeq, event.kind).toBe(20);
    }
  });

  it("leaves the order seq for an event that changes no membership or order", () => {
    for (const event of [
      checkin(20, "t", 2, "W2BBB"),
      removed(20, "t", 99),
      noteSet(20, "t", "net note"),
      orderModeSet(20, "t", "worked-sink"),
      workedSet(20, "t", 1),
      outcomeSet(20, 1, "worked"),
      cursorMoved(20, 2),
      roundStarted(20, 2),
      closed(20, "t"),
    ]) {
      expect(fold(three(), event).orderSeq, event.kind).toBe(4);
    }
  });
});

describe("`activeNcsCallsign` — net control's callsign, stored on the control events", () => {
  const startedBy = (seq: number, ncsCallsign?: string): WireEvent =>
    ({
      seq,
      kind: "session.started",
      actorId: uuid(100),
      at: "2026-07-17T00:00:00Z",
      payload: { definitionId: uuid(7), definitionVersion: 3, ...(ncsCallsign === undefined ? {} : { ncsCallsign }) },
    }) as unknown as WireEvent;
  const handedTo = (seq: number, newNcs: number, newNcsCallsign?: string): WireEvent =>
    ({
      seq,
      kind: "control.handed-off",
      actorId: uuid(100),
      at: "2026-07-17T00:05:00Z",
      payload: {
        newNcsAccountId: uuid(newNcs),
        ...(newNcsCallsign === undefined ? {} : { newNcsCallsign }),
      },
    }) as unknown as WireEvent;

  it("starts with nobody named", () => {
    expect(DEFAULT_SESSION_STATE.activeNcsCallsign).toBeNull();
  });

  it("names the starter from session.started's stored callsign", () => {
    const s = replay([startedBy(1, "W1AW")], 0);
    expect(s.activeNcsCallsign).toBe("W1AW");
  });

  it("moves to the callsign a hand-off or claim stored, and keeps it through the close", () => {
    const s = replay([startedBy(1, "W1AW"), handedTo(2, 555, "K0NEW"), closed(3, "2026-07-17T00:15:00Z")], 0);
    expect(s.activeNcsCallsign).toBe("K0NEW");
    expect(s.lifecycle).toBe("closed");
  });

  it("names nobody after a hand-off that stored no callsign, never the previous NCS", () => {
    const s = replay([startedBy(1, "W1AW"), handedTo(2, 555)], 0);
    expect(s.activeNcsCallsign).toBeNull();
    expect(s.activeNcsAccountId).toBe(uuid(555));
  });

  it("names nobody for a start written before the callsign was stored", () => {
    const s = replay([startedBy(1)], 0);
    expect(s.activeNcsCallsign).toBeNull();
    expect(s.activeNcsAccountId).toBe(uuid(100));
  });
});
