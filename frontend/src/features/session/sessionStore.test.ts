// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";

import { describe, expect, it } from "vitest";

import {
  buildRoster,
  countDistinctStates,
  createSessionStore,
  displayedConnection,
  selectDuplicateCheckIn,
  selectRoster,
} from "./sessionStore";
import { UNRESOLVABLE_VIA_LABEL } from "../nets/connectionPresentation";
import { workedInAnyRound } from "./sessionReducer";
import type { DisplayRosterEntry } from "./sessionStore";
import type { CheckinAddedEvent, SessionSummaryBody,
  PublicSessionSummary,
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
 * Store-mechanism tests. These assert STATE and the optimistic
 * pending→reconcile machinery, never rendered text. The store is a vanilla
 * Zustand store built from a factory so each test gets an isolated instance.
 */

const uuid = (n: number): string =>
  `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;

function summary(overrides: Partial<SessionSummaryBody> = {}): SessionSummaryBody {
  return {
    id: uuid(1),
    definitionId: uuid(7),
    definitionVersion: 3,
    lifecycle: "live",
    connections: [hfWay(14_250_000)],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 1,
    participantCount: 0,
    workingCheckInId: null,
    netNote: null,
    controlState: "active",
    roster: [],
    definition: {
      title: "Sunday Traffic Net",
      connections: [hfWay()],
      netCategory: "traffic",
      netType: "open",
    },
    ...overrides,
  };
}

function checkinEvent(
  seq: number,
  checkInId: number,
  callsign: string,
  clientEventId?: number,
): CheckinAddedEvent {
  const payload: CheckinAddedEvent["payload"] = {
    checkInId: uuid(checkInId),
    callsign,
  };
  return {
    seq,
    kind: "checkin.added",
    actorId: uuid(200),
    at: "2026-07-16T00:00:05Z",
    payload:
      clientEventId === undefined
        ? payload
        : { ...payload, clientEventId: uuid(clientEventId) },
  };
}

describe("sessionStore", () => {
  it("starts catching-up with an empty pending map and default session", () => {
    const store = createSessionStore();
    const s = store.getState();
    expect(s.connection).toBe("catching-up");
    expect(s.pending.size).toBe(0);
    expect(s.session.lastSeq).toBe(0);
    expect(s.session.lifecycle).toBe("scheduled");
  });

  it("seeds session and frozen metadata from a snapshot summary", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 5,
        roster: [
          { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), source: "staff", staying: "in-and-out", precedence: "routine", worked: false, outcome: "none", attempts: 0, outcomeHistory: [], version: 1, corrections: [] },
        ],
      }),
    );
    const s = store.getState();
    expect(s.session.lifecycle).toBe("live");
    expect(s.session.connections[0]?.plannedFrequencyHz).toBe(14_250_000);
    expect(s.session.lastSeq).toBe(5);
    expect(s.session.roster).toHaveLength(1);
    expect(s.meta?.definition.title).toBe("Sunday Traffic Net");
    expect(s.meta?.id).toBe(uuid(1));
  });

  it("seeds each entry's version from the public snapshot, and 1 only when the snapshot has none", () => {
    // The participant's staying toggle sends this back as expectedVersion, so
    // it must be the server's count, not a browser-made one.
    const publicEntry = {
      checkInId: uuid(42),
      callsign: "W1AW",
      addedAt: "t",
      source: "staff",
      staying: "in-and-out",
      precedence: "routine",
      version: 3,
    };
    const store = createSessionStore();
    store.getState().seedFromSnapshot({
      ...summary(),
      roster: [publicEntry],
    } as unknown as PublicSessionSummary);
    expect(store.getState().session.roster[0].version).toBe(3);

    const { version: _absent, ...older } = publicEntry;
    const fallback = createSessionStore();
    fallback.getState().seedFromSnapshot({
      ...summary(),
      roster: [older],
    } as unknown as PublicSessionSummary);
    expect(fallback.getState().session.roster[0].version).toBe(1);
  });

  it("seeds net control's stored callsign into the folded session, so a later hand-off can move it", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ activeNcsCallsign: "W1AW" }));
    expect(store.getState().session.activeNcsCallsign).toBe("W1AW");

    // A public snapshot carries no key: nobody is named.
    const { activeNcsCallsign: _absent, ...redacted } = summary({ activeNcsCallsign: "W1AW" });
    const publicStore = createSessionStore();
    publicStore.getState().seedFromSnapshot(redacted as unknown as PublicSessionSummary);
    expect(publicStore.getState().session.activeNcsCallsign).toBeNull();
  });

  it("surfaces the viewer's own role from the staff snapshot onto meta", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ viewerRole: "relay" }));
    expect(store.getState().meta?.viewerRole).toBe("relay");
  });

  it("defaults meta.viewerRole to null when the snapshot omits it (public view)", () => {
    const store = createSessionStore();
    // A redacted public snapshot carries no viewerRole; the store must not leave
    // meta without the field.
    store.getState().seedFromSnapshot(summary());
    expect(store.getState().meta?.viewerRole).toBeNull();
  });

  it("folds a live delta onto the seeded state and advances the cursor", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().applyEvent(checkinEvent(2, 42, "W1AW"));
    const s = store.getState();
    expect(s.session.roster).toHaveLength(1);
    expect(s.session.lastSeq).toBe(2);
  });

  it("drops a delta whose seq does not advance the cursor", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 5 }));
    store.getState().applyEvent(checkinEvent(3, 42, "W1AW"));
    expect(store.getState().session.roster).toHaveLength(0);
    expect(store.getState().session.lastSeq).toBe(5);
  });

  it("folds a catch-up batch onto the current state", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().applyCatchUp([
      checkinEvent(2, 42, "W1AW"),
      checkinEvent(3, 43, "N1CCK"),
    ]);
    const s = store.getState();
    expect(s.session.roster.map((r) => r.callsign)).toEqual(["W1AW", "N1CCK"]);
    expect(s.session.lastSeq).toBe(3);
  });

  it("renders a pending optimistic entry until its authoritative event echoes", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");

    const withPending = selectRoster(store.getState());
    expect(withPending).toHaveLength(1);
    expect(withPending[0]).toMatchObject({ callsign: "K2ABC", optimistic: true });
  });

  it("reconciles: the authoritative echo clears the pending entry with no duplicate", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");

    // The server echoes the same clientEventId on the authoritative event.
    store.getState().applyEvent(checkinEvent(2, 42, "K2ABC", 9));

    const s = store.getState();
    expect(s.pending.size).toBe(0);
    const rows = selectRoster(s);
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ callsign: "K2ABC", optimistic: false });
    expect(rows[0].key).toBe(uuid(42));
  });

  it("a viewer (no pending) renders the folded roster only — never a foreign pending", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    // A check-in that carries SOME OTHER client's clientEventId: a viewer has
    // no pending map, so it only ever sees the authoritative row.
    store.getState().applyEvent(checkinEvent(2, 42, "W1AW", 99));

    const rows = selectRoster(store.getState());
    expect(rows).toHaveLength(1);
    expect(rows.every((r) => !r.optimistic)).toBe(true);
  });

  it("keeps a pending entry whose clientEventId has not yet echoed", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");
    // A DIFFERENT authoritative check-in (no matching clientEventId) folds in.
    store.getState().applyEvent(checkinEvent(2, 42, "W1AW", 88));

    const s = store.getState();
    expect(s.pending.size).toBe(1);
    const rows = selectRoster(s);
    expect(rows).toHaveLength(2);
    expect(rows.filter((r) => r.optimistic)).toHaveLength(1);
  });

  it("a fresh re-snapshot clears any un-echoed pending entry (no orphaned optimistic row)", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");
    expect(store.getState().pending.size).toBe(1);

    // A hard reset (initial load re-run, or a post-1008 re-snapshot) is
    // authoritative — it is not an incremental fold the pending entry could
    // still reconcile against.
    store.getState().resetFromSnapshot(summary({ latestSeq: 5 }));

    const s = store.getState();
    expect(s.pending.size).toBe(0);
    expect(selectRoster(s).every((r) => !r.optimistic)).toBe(true);
  });

  it("removePending drops a pending entry, leaving the authoritative roster intact", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 1,
        roster: [
          { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), source: "staff", staying: "in-and-out", precedence: "routine", worked: false, outcome: "none", attempts: 0, outcomeHistory: [], version: 1, corrections: [] },
        ],
      }),
    );
    store.getState().addPending(uuid(9), "K2ABC");
    expect(store.getState().pending.size).toBe(1);

    store.getState().removePending(uuid(9));

    const s = store.getState();
    expect(s.pending.size).toBe(0);
    // The authoritative roster is untouched by the optimistic rollback.
    const rows = selectRoster(s);
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ callsign: "W1AW", optimistic: false });
  });

  it("removePending returns the SAME map reference when the key is absent (no needless re-notify)", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");

    const before = store.getState().pending;
    store.getState().removePending(uuid(77)); // a key that was never added
    const after = store.getState().pending;

    expect(after).toBe(before);
    expect(after.size).toBe(1);
  });

  it("removePending on an empty pending map is an inert same-ref no-op", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));

    const before = store.getState().pending;
    store.getState().removePending(uuid(9));
    expect(store.getState().pending).toBe(before);
    expect(store.getState().pending.size).toBe(0);
  });

  it("still reconciles on echo after removePending is added (reconcile-on-echo regression)", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");
    store.getState().applyEvent(checkinEvent(2, 42, "K2ABC", 9));

    expect(store.getState().pending.size).toBe(0);
    const rows = selectRoster(store.getState());
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ optimistic: false });
  });

  it("remembers which checkInId an echoed clientEventId became", () => {
    // The magic bar confirms the row its own commit produced AFTER the echo
    // replaces the pending entry with an authoritative one — and the fold drops
    // `clientEventId`, so only the store's reconcile step ever sees both ids
    // together.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");

    store.getState().applyEvent(checkinEvent(2, 42, "K2ABC", 9));

    expect(store.getState().echoed.get(uuid(9))).toBe(uuid(42));
    expect(store.getState().echoed.has(uuid(42))).toBe(false);
  });

  it("addPending carries signalReport and staying onto the optimistic display row", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC", "599", "staying-for-comments");

    const rows = selectRoster(store.getState());
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({
      callsign: "K2ABC",
      optimistic: true,
      signalReport: "599",
      staying: "staying-for-comments",
    });
  });

  it("addPending defaults staying to in-and-out and signalReport to null when omitted", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");

    const rows = selectRoster(store.getState());
    expect(rows[0].staying).toBe("in-and-out");
    expect(rows[0].signalReport).toBeNull();
  });

  it("buildRoster surfaces addedBy on an authoritative row and null on a pending one (post-net summary's NCS-callsign derivation)", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 1,
        roster: [
          {
            checkInId: uuid(42),
            callsign: "W1AW",
            addedAt: "t",
            addedBy: uuid(200),
            source: "staff",
            staying: "in-and-out",
            precedence: "routine",
            worked: false,
            outcome: "none",
            attempts: 0,
            outcomeHistory: [],
            version: 1,
            corrections: [],
          },
        ],
      }),
    );
    store.getState().addPending(uuid(9), "K2ABC");
    const rows = selectRoster(store.getState());
    expect(rows.find((r) => r.callsign === "W1AW")).toMatchObject({ addedBy: uuid(200) });
    expect(rows.find((r) => r.callsign === "K2ABC")).toMatchObject({ addedBy: null });
  });

  it("buildRoster surfaces addedAt on an authoritative row (Heard column)", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 1,
        roster: [
          {
            checkInId: uuid(42),
            callsign: "W1AW",
            addedAt: "2026-07-16T00:00:00Z",
            addedBy: uuid(200),
            source: "staff",
            staying: "in-and-out",
            precedence: "routine",
            worked: false,
            outcome: "none",
            attempts: 0,
            outcomeHistory: [],
            version: 1,
            corrections: [],
          },
        ],
      }),
    );
    const rows = selectRoster(store.getState());
    expect(rows[0]).toMatchObject({ addedAt: "2026-07-16T00:00:00Z" });
  });

  it("addPending stamps the optimistic row's addedAt at the given instant (Heard column)", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");

    const rows = selectRoster(store.getState(), Date.parse("2026-07-16T00:05:00Z"));
    expect(rows[0].addedAt).toBe("2026-07-16T00:05:00.000Z");
  });

  it("buildRoster surfaces signalReport and staying on authoritative rows", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 1,
        roster: [
          {
            checkInId: uuid(42),
            callsign: "W1AW",
            addedAt: "t",
            addedBy: uuid(200),
            source: "staff",
            signalReport: "579",
            staying: "in-and-out",
            precedence: "routine",
            worked: false,
            outcome: "none",
            attempts: 0,
            outcomeHistory: [],
            version: 1,
            corrections: [],
          },
        ],
      }),
    );
    const rows = selectRoster(store.getState());
    expect(rows[0]).toMatchObject({
      callsign: "W1AW",
      optimistic: false,
      signalReport: "579",
      staying: "in-and-out",
    });
  });

  it("buildRoster derives working/worked/notes and stateFromSummary reads the cursor + net note", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 3,
        workingCheckInId: uuid(42),
        netNote: "Weekly traffic net",
        roster: [
          {
            checkInId: uuid(42),
            callsign: "W1AW",
            addedAt: "t",
            addedBy: uuid(200),
            source: "staff",
            staying: "in-and-out",
            precedence: "routine",
            worked: false,
            outcome: "none",
            attempts: 0,
            outcomeHistory: [],
            version: 1,
            corrections: [],
          },
          {
            checkInId: uuid(43),
            callsign: "N1CCK",
            addedAt: "t",
            addedBy: uuid(200),
            source: "staff",
            staying: "in-and-out",
            precedence: "routine",
            notes: "handled 2 pieces",
            worked: true,
            outcome: "worked",
            attempts: 0,
            outcomeHistory: [],
            version: 2,
            corrections: [],
          },
        ],
      }),
    );
    // The session-level cursor + net note fold onto SessionState.
    expect(store.getState().session.workingCheckInId).toBe(uuid(42));
    expect(store.getState().session.netNote).toBe("Weekly traffic net");
    const rows = selectRoster(store.getState());
    expect(rows[0]).toMatchObject({ working: true, outcome: null, notes: null });
    // 43 has been worked (cursor left it) and carries a note.
    expect(rows[1]).toMatchObject({
      working: false,
      outcome: { kind: "worked" },
      notes: "handled 2 pieces",
    });
  });

  it("seeds this round's outcome from the owner roster and none from a public one", () => {
    const owner = {
      checkInId: uuid(42),
      callsign: "W1AW",
      addedAt: "t",
      addedBy: uuid(200),
      source: "staff" as const,
      staying: "in-and-out" as const,
      precedence: "routine" as const,
      worked: false,
      outcome: "no-answer" as const,
      attempts: 2,
      outcomeHistory: [],
      version: 1,
      corrections: [],
    };
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ roster: [owner] }));
    expect(store.getState().session.roster[0]?.outcome).toEqual({
      kind: "no-answer",
      attempts: 2,
    });
    expect(selectRoster(store.getState())[0]?.outcome).toEqual({ kind: "no-answer", attempts: 2 });

    const {
      worked: _w,
      outcome: _o,
      attempts: _a,
      outcomeHistory: _h,
      ...publicEntry
    } = owner;
    store
      .getState()
      .seedFromSnapshot(summary({ roster: [publicEntry] } as unknown as Partial<SessionSummaryBody>));
    expect(store.getState().session.roster[0]?.outcome).toBeNull();
  });

  it("seeds the current round and each entry's outcome history from the owner snapshot", () => {
    const owner = {
      checkInId: uuid(42),
      callsign: "W1AW",
      addedAt: "t",
      addedBy: uuid(200),
      source: "staff" as const,
      staying: "in-and-out" as const,
      precedence: "routine" as const,
      worked: true,
      outcome: "none" as const,
      attempts: 0,
      outcomeHistory: [
        { round: 1, outcome: "worked" as const, attempts: 0 },
        // A token this client does not know: history holds only rounds that
        // had an outcome, so an item that parses to none is dropped.
        { round: 2, outcome: "skipped" as unknown as "worked", attempts: 0 },
        { round: 3, outcome: "no-answer" as const, attempts: 2 },
      ],
      version: 1,
      corrections: [],
    };
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ round: 4, roster: [owner] }));
    expect(store.getState().session.round).toBe(4);
    expect(store.getState().session.roster[0]?.outcomeHistory).toEqual([
      { round: 1, outcome: { kind: "worked" } },
      { round: 3, outcome: { kind: "no-answer", attempts: 2 } },
    ]);
    // Worked in round 1, uncalled this round: worked in ANY round by the server's
    // rule, which the history carries, while the row shows this round's none.
    expect(workedInAnyRound(store.getState().session.roster[0]!)).toBe(true);
    expect(selectRoster(store.getState())[0]?.outcome).toBeNull();
  });

  it("seeds the roll seq from the owner snapshot, and zero from one without it", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ rollSeq: 17 }));
    expect(store.getState().session.rollSeq).toBe(17);
    store.getState().seedFromSnapshot(
      summary({ rollSeq: undefined } as unknown as Partial<SessionSummaryBody>),
    );
    expect(store.getState().session.rollSeq).toBe(0);
  });

  it("seeds the order seq and the arrangement from the owner snapshot, and defaults without them", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ orderSeq: 23, arranged: true }));
    expect(store.getState().session.orderSeq).toBe(23);
    expect(store.getState().session.arranged).toBe(true);
    store.getState().seedFromSnapshot(
      summary({ orderSeq: undefined, arranged: undefined } as unknown as Partial<SessionSummaryBody>),
    );
    expect(store.getState().session.orderSeq).toBe(0);
    expect(store.getState().session.arranged).toBe(false);
  });

  it("a snapshot without a round or history (an older or public one) seeds round one and none", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        roster: [
          {
            checkInId: uuid(42),
            callsign: "W1AW",
            addedAt: "t",
            addedBy: uuid(200),
          },
        ],
      } as unknown as Partial<SessionSummaryBody>),
    );
    expect(store.getState().session.round).toBe(1);
    expect(store.getState().session.roster[0]?.outcomeHistory).toEqual([]);
  });

  it("a snapshot with no connections key seeds an empty set rather than throwing the roster render", () => {
    // `connections` was once read straight through where
    // every neighbour in `stateFromSummary` is defensive. An absent key made
    // `viaLabel` call `.find` on `undefined`, which throws — taking the WHOLE
    // roster render down, not one cell.
    const store = createSessionStore();
    const { connections: _dropped, ...withoutConnections } = summary({
      latestSeq: 5,
      roster: [
        {
          checkInId: uuid(42),
          callsign: "W1AW",
          addedAt: "t",
          source: "staff",
          via: { kind: "connection", connectionId: uuid(99) },
        },
      ],
    } as unknown as Partial<SessionSummaryBody>);
    store
      .getState()
      .seedFromSnapshot(withoutConnections as unknown as SessionSummaryBody);
    expect(store.getState().session.connections).toEqual([]);
    const rows = selectRoster(store.getState());
    // And the row still renders — as UNRESOLVABLE, which is the truthful answer
    // for a `via` that cannot be resolved against the set on hand.
    expect(rows[0].viaLabel).toBe(UNRESOLVABLE_VIA_LABEL);
  });

  it("a PUBLIC snapshot carrying staying/precedence/traffic/publicNote seeds THOSE values, not the absent-key defaults", () => {
    // The snapshot half of the frontend confinement. The
    // account-less `GET /…/live` body is what seeds this store on first paint;
    // if the server's projection is reverted, the fields arrive absent and
    // `stateFromSummary`'s historical defaults quietly supply `in-and-out` /
    // `routine` / `null`. Seeded NON-DEFAULT so the two cases are
    // distinguishable.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 5,
        roster: [
          {
            checkInId: uuid(42),
            callsign: "W1AW",
            addedAt: "t",
            source: "staff",
            staying: "staying-for-comments",
            precedence: "emergency",
            traffic: 3,
            publicNote: "relaying for the county EOC",
            via: null,
          },
        ],
      } as unknown as Partial<SessionSummaryBody>),
    );
    const rows = selectRoster(store.getState());
    expect(rows[0]).toMatchObject({
      staying: "staying-for-comments",
      precedence: "emergency",
      traffic: 3,
      publicNote: "relaying for the county EOC",
      via: null,
    });
    // The redacted-at-the-server fields still fold to their safe absentee values.
    expect(rows[0].signalReport).toBeNull();
    expect(rows[0].notes).toBeNull();
  });

  it("a public snapshot with no netNote folds netNote to null", () => {
    const store = createSessionStore();
    // The public view carries workingCheckInId (public radio data) but never
    // netNote — it must fold cleanly to null, not undefined.
    store.getState().seedFromSnapshot(
      summary({ latestSeq: 1, workingCheckInId: uuid(42), netNote: undefined as never }),
    );
    expect(store.getState().session.netNote).toBeNull();
    expect(store.getState().session.workingCheckInId).toBe(uuid(42));
  });

  it("setConnection updates the connection state", () => {
    const store = createSessionStore();
    store.getState().setConnection("out-of-sync");
    expect(store.getState().connection).toBe("out-of-sync");
    store.getState().setConnection("live");
    expect(store.getState().connection).toBe("live");
  });
});

describe("sessionStore — ephemeral soft-lock slice", () => {
  const uuidLocal = uuid;

  it("applyLock adds a lock entry to the locks slice WITHOUT touching SessionState", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 1,
        roster: [
          { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuidLocal(200), source: "staff", staying: "in-and-out", precedence: "routine", worked: false, outcome: "none", attempts: 0, outcomeHistory: [], version: 1, corrections: [] },
        ],
      }),
    );
    const sessionBefore = store.getState().session;
    store.getState().applyLock({
      checkInId: uuid(42),
      holderCallsign: "W2BCD",
      expiresAt: "2026-07-16T00:00:15Z",
    });
    const s = store.getState();
    expect(s.locks.get(uuid(42))).toEqual({
      holderCallsign: "W2BCD",
      expiresAt: "2026-07-16T00:00:15Z",
    });
    // The fold state is untouched — a lock is not a session-state transition.
    expect(s.session).toBe(sessionBefore);
  });

  it("applyLock with a null holder (release) drops the lock entry", () => {
    const store = createSessionStore();
    store.getState().applyLock({ checkInId: uuid(42), holderCallsign: "W2BCD", expiresAt: "t" });
    store.getState().applyLock({ checkInId: uuid(42), holderCallsign: null, expiresAt: null });
    expect(store.getState().locks.has(uuid(42))).toBe(false);
  });

  it("releasing an absent lock returns the SAME map reference (no needless re-notify)", () => {
    const store = createSessionStore();
    const before = store.getState().locks;
    store.getState().applyLock({ checkInId: uuidLocal(99), holderCallsign: null, expiresAt: null });
    expect(store.getState().locks).toBe(before);
  });

  it("a snapshot re-seed clears the ephemeral locks slice", () => {
    const store = createSessionStore();
    store.getState().applyLock({ checkInId: uuid(42), holderCallsign: "W2BCD", expiresAt: "t" });
    expect(store.getState().locks.size).toBe(1);
    store.getState().resetFromSnapshot(summary({ latestSeq: 2 }));
    expect(store.getState().locks.size).toBe(0);
  });

  it("selectRoster marks a locked-by-another row read-only and carries corrections/version", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 1,
        roster: [
          {
            checkInId: uuid(42),
            callsign: "W1AW",
            addedAt: "t",
            addedBy: uuidLocal(200),
            source: "staff",
            staying: "in-and-out",
            precedence: "routine",
            worked: false,
            outcome: "none",
            attempts: 0,
            outcomeHistory: [],
            version: 3,
            corrections: [{ field: "callsign", from: "W1AV", to: "W1AW", at: "t" }],
          },
        ],
      }),
    );
    store.getState().applyLock({ checkInId: uuid(42), holderCallsign: "W2BCD", expiresAt: "t" });
    const rows = selectRoster(store.getState());
    expect(rows[0].lockedBy).toBe("W2BCD");
    expect(rows[0].version).toBe(3);
    expect(rows[0].corrections).toHaveLength(1);
  });

  it("a lock entry self-expires client-side once its own expiresAt has passed", () => {
    // The lock slice is never event-sourced/resynced — a lost release
    // frame (broadcast lag, or a resumed WS connection) could otherwise leave
    // a "locked by another" flag stuck forever. Honoring the lease's own
    // expiresAt client-side bounds that staleness to the TTL instead.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        latestSeq: 1,
        roster: [
          { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuidLocal(200), source: "staff", staying: "in-and-out", precedence: "routine", worked: false, outcome: "none", attempts: 0, outcomeHistory: [], version: 1, corrections: [] },
        ],
      }),
    );
    store.getState().applyLock({
      checkInId: uuid(42),
      holderCallsign: "W2BCD",
      expiresAt: "2026-01-01T00:00:15.000Z",
    });

    const beforeExpiry = selectRoster(store.getState(), Date.parse("2026-01-01T00:00:14.000Z"));
    expect(beforeExpiry[0].lockedBy).toBe("W2BCD");

    const afterExpiry = selectRoster(store.getState(), Date.parse("2026-01-01T00:00:16.000Z"));
    expect(afterExpiry[0].lockedBy).toBeNull();

    // The raw slice itself is untouched — only the DERIVED render view treats
    // it as expired (no frame is needed to correct it later; the next real
    // `lock` frame, if any, still applies normally).
    expect(store.getState().locks.get(uuid(42))?.holderCallsign).toBe("W2BCD");
  });

  it("buildRoster treats an unparseable expiresAt as not-expired (defensive, matches existing lock fixtures)", () => {
    const roster = [
      { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: null, signalReport: null, source: "staff" as const, staying: "in-and-out" as const, name: null, location: null, grid: null, precedence: "routine" as const, traffic: null, notes: null, publicNote: null, via: null, relayedBy: null, outcome: null, outcomeHistory: [], version: 1, corrections: [] },
    ];
    const locks = new Map([[uuid(42), { holderCallsign: "W2BCD", expiresAt: "not-a-date" }]]);
    const rows = buildRoster(
      roster,
      new Map(),
      locks,
      null,
      Date.parse("2026-01-01T00:00:00Z"),
      null,
      [],
    );
    expect(rows[0].lockedBy).toBe("W2BCD");
  });
});

describe("the roster ordering mode", () => {
  const modeEntry = (id: number, callsign: string, worked = false) => ({
    checkInId: uuid(id),
    callsign,
    addedAt: "t",
    addedBy: null,
    source: "staff" as const,
    signalReport: null,
    staying: "in-and-out" as const,
    name: null,
    location: null,
    grid: null,
    precedence: "routine" as const,
    traffic: null,
    notes: null,
    publicNote: null,
    via: null,
    relayedBy: null,
    outcome: worked ? { kind: "worked" as const } : null,
    outcomeHistory: [],
    version: 1,
    corrections: [],
  });

  it("stateFromSummary reads the ordering mode off the folded summary", () => {
    const store = createSessionStore();
    store
      .getState()
      .seedFromSnapshot(
        summary({ rosterOrderMode: "worked-sink" } as Partial<SessionSummaryBody>),
      );
    expect(store.getState().session.rosterOrderMode).toBe("worked-sink");
  });

  it("a summary with no ordering mode (the public view) seeds the legacy default", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary());
    expect(store.getState().session.rosterOrderMode).toBe("manual");
  });

  it("buildRoster performs NO sort and NO partition of its own", () => {
    // Order is a SHARED, server-authoritative fact. Handed a
    // roster with worked entries interleaved, buildRoster must hand it back in
    // exactly that order, with this client's optimistic rows appended last.
    const interleaved = [
      modeEntry(1, "W1AAA", true),
      modeEntry(2, "W1BBB"),
      modeEntry(3, "W1CCC", true),
      modeEntry(4, "W1DDD"),
    ];
    const pending = new Map([
      [
        uuid(9),
        {
          clientEventId: uuid(9),
          callsign: "W1EEE",
          source: "staff" as const,
          signalReport: null,
          staying: "in-and-out" as const,
          via: null,
          relayedBy: null,
        },
      ],
    ]);
    const rows = buildRoster(interleaved, pending, new Map(), null, Date.now(), null, []);
    expect(rows.map((r) => r.callsign)).toEqual([
      "W1AAA",
      "W1BBB",
      "W1CCC",
      "W1DDD",
      "W1EEE",
    ]);
    expect(rows.map((r) => r.optimistic)).toEqual([false, false, false, false, true]);
  });
});

describe("the next station slice", () => {
  const ids = (n: readonly number[]): string[] => n.map(uuid);
  const rosterIds = (store: ReturnType<typeof createSessionStore>): string[] =>
    store.getState().session.roster.map((e) => e.checkInId);

  it("seeds from the snapshot at the snapshot's own seq", () => {
    const store = createSessionStore();
    store
      .getState()
      .seedFromSnapshot(summary({ latestSeq: 7, next: uuid(42), roundComplete: false }));
    expect(store.getState().next).toEqual({ seq: 7, checkInId: uuid(42), roundComplete: false });
  });

  it("seeds an absent next and roundComplete as none", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 4 }));
    expect(store.getState().next).toEqual({ seq: 4, checkInId: null, roundComplete: false });
  });

  it("drops a frame older than the one it holds and takes an equal or newer one", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 5, next: uuid(1) }));

    store.getState().applyNext({ type: "next", seq: 4, next: uuid(2), roundComplete: false });
    expect(store.getState().next.checkInId).toBe(uuid(1));

    store.getState().applyNext({ type: "next", seq: 5, next: uuid(3), roundComplete: false });
    expect(store.getState().next).toEqual({ seq: 5, checkInId: uuid(3), roundComplete: false });

    store.getState().applyNext({ type: "next", seq: 9, next: null, roundComplete: true });
    expect(store.getState().next).toEqual({ seq: 9, checkInId: null, roundComplete: true });
  });

  it("never folds a frame: the session and its cursor are untouched by an owner frame", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 5 }));
    const session = store.getState().session;
    store.getState().applyNext({ type: "next", seq: 6, next: uuid(2), roundComplete: false });
    expect(store.getState().session).toBe(session);
  });

  it("reorders the roster totally by a public frame's view order", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().applyCatchUp([
      checkinEvent(2, 1, "W1AAA"),
      checkinEvent(3, 2, "W1BBB"),
      checkinEvent(4, 3, "W1CCC"),
    ]);

    // An unknown id is ignored; the unnamed row keeps its place after the rest.
    // The frame's seq sits above the fold's cursor, which it must not move.
    store
      .getState()
      .applyNext({ type: "next", seq: 9, next: uuid(3), viewOrder: ids([3, 99, 1]) });
    expect(rosterIds(store)).toEqual(ids([3, 1, 2]));
    expect(store.getState().session.lastSeq).toBe(4);
    expect(store.getState().next.seq).toBe(9);
  });

  it("keeps the session reference when a public frame's view order is unchanged", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().applyCatchUp([checkinEvent(2, 1, "W1AAA"), checkinEvent(3, 2, "W1BBB")]);
    const session = store.getState().session;

    store.getState().applyNext({ type: "next", seq: 3, next: uuid(1), viewOrder: ids([1, 2]) });

    expect(store.getState().next.checkInId).toBe(uuid(1));
    expect(store.getState().session).toBe(session);
  });

  it("leaves the roster alone when the public frame is stale", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().applyCatchUp([checkinEvent(2, 1, "W1AAA"), checkinEvent(3, 2, "W1BBB")]);
    store.getState().applyNext({ type: "next", seq: 3, next: null, viewOrder: ids([1, 2]) });
    store.getState().applyNext({ type: "next", seq: 2, next: null, viewOrder: ids([2, 1]) });
    expect(rosterIds(store)).toEqual(ids([1, 2]));
  });

  it("a reseed replaces the slice, even with an older seq", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ latestSeq: 5 }));
    store.getState().applyNext({ type: "next", seq: 8, next: uuid(1), roundComplete: true });
    store.getState().resetFromSnapshot(summary({ latestSeq: 3, next: uuid(2) }));
    expect(store.getState().next).toEqual({ seq: 3, checkInId: uuid(2), roundComplete: false });
  });
});

describe("displayedConnection", () => {
  it("surfaces net-paused when the transport is live and control is stalled", () => {
    expect(displayedConnection("live", "stalled")).toBe("net-paused");
  });

  it("stays live when the transport is live and control is active", () => {
    expect(displayedConnection("live", "active")).toBe("live");
  });

  it("lets transport degradation dominate a stalled control status", () => {
    // I'm not even seeing live data — my degraded transport wins over the pause.
    expect(displayedConnection("catching-up", "stalled")).toBe("catching-up");
    expect(displayedConnection("out-of-sync", "stalled")).toBe("out-of-sync");
    expect(displayedConnection("catching-up", "active")).toBe("catching-up");
  });
});

describe("countDistinctStates (post-net summary's States/provinces stat)", () => {
  // There is no structured per-check-in state field (only the net DEFINITION
  // carries one) — this is a best-effort parse of each entry's free-text
  // `location` ("Atlanta GA", "Ottawa, ON"): the trailing two-letter token.
  it("counts distinct trailing two-letter state/province codes", () => {
    expect(countDistinctStates(["Atlanta GA", "Boise ID", "Provo UT"])).toBe(3);
  });

  it("de-duplicates the same code across multiple entries", () => {
    expect(countDistinctStates(["Atlanta GA", "Savannah GA"])).toBe(1);
  });

  it("is case-insensitive", () => {
    expect(countDistinctStates(["Atlanta ga", "Boise ID"])).toBe(2);
  });

  it("ignores a null location and a string with no trailing two-letter code", () => {
    expect(countDistinctStates(["Atlanta GA", null, "unknown"])).toBe(1);
  });

  it("returns 0 for an empty roster", () => {
    expect(countDistinctStates([])).toBe(0);
  });
});


describe("selectDuplicateCheckIn (the duplicate check-in derivation)", () => {
  /**
   * A display roster built through the real snapshot → `selectRoster` path, so
   * the selector meets the exact shape the console renders rather than a
   * hand-rolled literal that could drift from it.
   */
  function rosterOf(
    entries: readonly {
      readonly callsign: string;
      readonly worked: boolean;
      readonly working?: boolean;
    }[],
  ): DisplayRosterEntry[] {
    const store = createSessionStore();
    const cursorIndex = entries.findIndex((entry) => entry.working === true);
    store.getState().seedFromSnapshot(
      summary({
        workingCheckInId: cursorIndex === -1 ? null : uuid(500 + cursorIndex),
        roster: entries.map((entry, index) => ({
          checkInId: uuid(500 + index),
          callsign: entry.callsign,
          addedAt: "t",
          addedBy: uuid(200),
          source: "staff" as const,
          staying: "in-and-out" as const,
          precedence: "routine" as const,
          worked: entry.worked,
          outcome: entry.worked ? ("worked" as const) : ("none" as const),
          attempts: 0,
          outcomeHistory: [],
          version: 1,
          corrections: [],
        })),
      }),
    );
    return selectRoster(store.getState());
  }

  it("reports unworked when a roster entry carries the callsign and has not been worked", () => {
    const roster = rosterOf([{ callsign: "W1AW", worked: false }]);
    expect(selectDuplicateCheckIn(roster, "W1AW")).toBe("unworked");
  });

  it("reports worked when the only matching entry has already been worked", () => {
    const roster = rosterOf([{ callsign: "W1AW", worked: true }]);
    expect(selectDuplicateCheckIn(roster, "W1AW")).toBe("worked");
  });

  it("prefers the outstanding entry when the same callsign is on the roster both worked and unworked", () => {
    // First-match order deliberately puts the WORKED one first: a `find`-first
    // implementation would report the station finished while one entry still
    // awaits its turn.
    const roster = rosterOf([
      { callsign: "W1AW", worked: true },
      { callsign: "W1AW", worked: false },
    ]);
    expect(selectDuplicateCheckIn(roster, "W1AW")).toBe("unworked");
  });

  it("reports unworked for a match that currently holds the working cursor", () => {
    // The cursor sitting ON a station means it has not been completed.
    const roster = rosterOf([{ callsign: "W1AW", worked: false, working: true }]);
    expect(selectDuplicateCheckIn(roster, "W1AW")).toBe("unworked");
  });

  it("reports unworked for a station worked only in an earlier round", () => {
    // Go to says "waiting" for it: this round has not called it yet.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(
      summary({
        round: 2,
        roster: [
          {
            checkInId: uuid(500),
            callsign: "W1AW",
            addedAt: "t",
            addedBy: uuid(200),
            source: "staff" as const,
            staying: "in-and-out" as const,
            precedence: "routine" as const,
            worked: true,
            outcome: "none" as const,
            attempts: 0,
            outcomeHistory: [{ round: 1, outcome: "worked" as const, attempts: 0 }],
            version: 1,
            corrections: [],
          },
        ],
      }),
    );
    expect(selectDuplicateCheckIn(selectRoster(store.getState()), "W1AW")).toBe("unworked");
  });

  it("reports none for a callsign absent from the roster", () => {
    const roster = rosterOf([{ callsign: "W1AW", worked: false }]);
    expect(selectDuplicateCheckIn(roster, "K2ABC")).toBe("none");
  });

  it("reports none for an empty roster", () => {
    expect(selectDuplicateCheckIn([], "W1AW")).toBe("none");
  });

  it("reports none for an empty or whitespace-only callsign", () => {
    const roster = rosterOf([{ callsign: "W1AW", worked: false }]);
    expect(selectDuplicateCheckIn(roster, "")).toBe("none");
    expect(selectDuplicateCheckIn(roster, "   ")).toBe("none");
  });

  it("matches the callsign case-insensitively, as the server's normalization does", () => {
    const roster = rosterOf([{ callsign: "N1CCK", worked: false }]);
    expect(selectDuplicateCheckIn(roster, "n1cck")).toBe("unworked");
  });

  it("matches the callsign after trimming, as the server's normalization does", () => {
    const roster = rosterOf([{ callsign: "W1AW", worked: false }]);
    expect(selectDuplicateCheckIn(roster, "  W1AW  ")).toBe("unworked");
  });

  it("matches a portable-designator callsign against the bare roster entry", () => {
    // `parse_callsign` strips every `/`-segment, so W1AW/P and DL/W1AW/P both
    // land on the roster as W1AW — they ARE this station, one round-trip later.
    const roster = rosterOf([{ callsign: "W1AW", worked: false }]);
    expect(selectDuplicateCheckIn(roster, "W1AW/P")).toBe("unworked");
    expect(selectDuplicateCheckIn(roster, "DL/W1AW/P")).toBe("unworked");
  });

  it("carries the worked state through a portable-designator match", () => {
    const roster = rosterOf([{ callsign: "W1AW", worked: true }]);
    expect(selectDuplicateCheckIn(roster, "DL/W1AW/P")).toBe("worked");
  });

  it("does not match a station whose base is absent from the roster", () => {
    // Renamed 2026-08-29: this fixture shares NO segment with `W1AW/P`, so it
    // never exercised over-matching — the genuine collision cases below do.
    const roster = rosterOf([{ callsign: "K2ABC", worked: false }]);
    expect(selectDuplicateCheckIn(roster, "W1AW/P")).toBe("none");
  });

  /**
   * Optimistic pending rows carry the operator's RAW typed text — `addPending`
   * stores it unnormalized, and `selectRoster` folds it into the same display
   * roster the selector reads. Every case below therefore meets an entry the
   * server has never seen: arbitrary case, designators intact, and not
   * necessarily a valid callsign at all.
   */
  function rosterWithPending(typedText: string): DisplayRosterEntry[] {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ roster: [] }));
    store.getState().addPending(uuid(900), typedText);
    return selectRoster(store.getState());
  }

  it("matches a pending row typed with a designator against the bare base typed next", () => {
    // The portable station double-entered inside the echo window: the pending
    // row still reads `W1AW/P`, the server will store both as `W1AW`.
    expect(selectDuplicateCheckIn(rosterWithPending("W1AW/P"), "W1AW")).toBe("unworked");
  });

  it("matches a pending row against a byte-identical repeat of what was typed", () => {
    expect(selectDuplicateCheckIn(rosterWithPending("W1AW/P"), "W1AW/P")).toBe("unworked");
    expect(selectDuplicateCheckIn(rosterWithPending("w1aw/p"), "W1AW/P")).toBe("unworked");
  });

  it("does not match a pending row that collides only on a designator segment", () => {
    // Two different portable stations, both `/P`. The shared segment is a
    // designator on BOTH sides, so nothing here is the same station.
    expect(selectDuplicateCheckIn(rosterWithPending("K2ABC/P"), "W1AW/P")).toBe("none");
    expect(selectDuplicateCheckIn(rosterWithPending("K2ABC/MM"), "W1AW/MM")).toBe("none");
  });

  it("does not match a pending row whose whole text is a designator, not a base", () => {
    // `DL` and `KP4` are prefixes, not assigned base calls — the server refuses
    // both, and `DL/N1CCK` is N1CCK checking in, not a repeat of either.
    expect(selectDuplicateCheckIn(rosterWithPending("DL"), "DL/N1CCK")).toBe("none");
    expect(selectDuplicateCheckIn(rosterWithPending("KP4"), "KP4/N1CCK")).toBe("none");
  });
});

describe("the way-in stamp slice", () => {
  const stampedConnection = { kind: "connection", connectionId: hfWay().id } as const;

  it("starts unset — nothing seeds it from the session's connections", () => {
    // Asserted as an EQUALITY against the observed seeded state, not as
    // "it isn't connections[0]": a criterion guarding an OMISSION goes slack the
    // moment it only refuses one particular substitution. The stamp is `null`
    // and nothing else.
    const store = createSessionStore();
    expect(store.getState().viaStamp).toBeNull();

    store.getState().seedFromSnapshot(summary());
    expect(store.getState().viaStamp).toBeNull();
  });

  it("stays unset on a ONE-connection session, where defaulting looks unarguable", () => {
    // The named hazard. A single-connection net already exports correctly
    // with `via` absent, through the ADIF-only fallback, so a default buys
    // nothing and costs the "not recorded" fact. Every other fixture leaves
    // this shortcut unexercised.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ connections: [hfWay()] }));
    expect(store.getState().viaStamp).toBeNull();
  });

  it("survives seedFromSnapshot — it is a SIBLING slice, not part of `session`", () => {
    // `seedFromSnapshot` replaces `session` wholesale on every
    // authoritative reset (initial load, catch-up, post-1008 re-snapshot), so a
    // stamp held inside it is silently wiped the first time the socket resyncs
    // mid-net — which the operator would discover only from a run of check-ins
    // that recorded nothing.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary());
    store.getState().setViaStamp(stampedConnection);

    store.getState().seedFromSnapshot(summary({ latestSeq: 9 }));

    expect(store.getState().viaStamp).toEqual(stampedConnection);
  });

  it("returns to unset when a reseed no longer lists the stamped connection", () => {
    // The stamp deliberately SURVIVES a
    // resync (the test above), which is what strands it when the owner edits
    // the connection list mid-net: `sendableVia` then refuses the dangling id
    // and EVERY subsequent check-in silently records no way in, while the
    // control still claims a stamp is set. Clearing it here is the only place
    // that sees both the surviving stamp and the incoming connection set.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary());
    store.getState().setViaStamp(stampedConnection);

    store.getState().seedFromSnapshot(
      summary({ connections: [{ ...hfWay(), id: uuid(0x99) }] }),
    );

    expect(store.getState().viaStamp).toBeNull();
  });

  it("keeps a FREE-TEXT stamp across the same reseed — it resolves against nothing", () => {
    // The clearing rule is narrower than "clear on reseed". Free text names no
    // connection, so no snapshot can strand it, and wiping it would take back
    // the very thing `viaStamp`'s exclusion from the reset exists to protect.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary());
    store.getState().setViaStamp({ kind: "unlisted", text: "Bob's hotspot" });

    store.getState().seedFromSnapshot(
      summary({ connections: [{ ...hfWay(), id: uuid(0x99) }] }),
    );

    expect(store.getState().viaStamp).toEqual({ kind: "unlisted", text: "Bob's hotspot" });
  });

  it("clears back to unset, so the operator can return to recording nothing", () => {
    const store = createSessionStore();
    store.getState().setViaStamp(stampedConnection);
    store.getState().setViaStamp(null);
    expect(store.getState().viaStamp).toBeNull();
  });

  it("holds free text as its own shape, never collapsed to the connection one", () => {
    const store = createSessionStore();
    store.getState().setViaStamp({ kind: "unlisted", text: "Bob's hotspot" });
    expect(store.getState().viaStamp).toEqual({
      kind: "unlisted",
      text: "Bob's hotspot",
    });
  });
});

describe("the optimistic row's way in", () => {
  it("renders the way-in LABEL on a pending row, before any echo arrives", () => {
    // Without this the operator stamps HF, commits, and watches a row appear
    // with no way in — which teaches them the stamp did not take, on the one
    // surface whose whole job is to reassure them it did.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary());
    store
      .getState()
      .addPending(uuid(900), "N1CCK", null, "in-and-out", "staff", {
        kind: "connection",
        connectionId: hfWay().id,
      });

    const [row] = selectRoster(store.getState());
    expect(row.optimistic).toBe(true);
    expect(row.via).toEqual({ kind: "connection", connectionId: hfWay().id });
    expect(row.viaLabel).toBe("HF — 14.250 MHz");
  });

  it("shows free text on a pending row as the operator's own words", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary());
    store
      .getState()
      .addPending(uuid(901), "W1AW", null, "in-and-out", "staff", {
        kind: "unlisted",
        text: "Bob's hotspot",
      });

    const [row] = selectRoster(store.getState());
    expect(row.viaLabel).toBe("Bob's hotspot");
  });

  it("still shows NOT RECORDED on a pending row nobody stamped a way in for", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary());
    store.getState().addPending(uuid(902), "K2ABC");

    const [row] = selectRoster(store.getState());
    expect(row.via).toBeNull();
    expect(row.viaLabel).toBeNull();
  });

  it("resolves a pending row's way in against the LIVE connection set, like an echoed one", () => {
    // A mid-net QSY re-labels the row it is already on; a pending row must not
    // be the one place that keeps the old words.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary());
    store
      .getState()
      .addPending(uuid(903), "N1CCK", null, "in-and-out", "staff", {
        kind: "connection",
        connectionId: hfWay().id,
      });

    const moved = { ...hfWay(), plannedFrequencyHz: 7_180_000, band: "40m" };
    const [row] = buildRoster(
      store.getState().session.roster,
      store.getState().pending,
      new Map(),
      null,
      Date.now(),
      null,
      [moved],
    );
    expect(row.viaLabel).toBe("HF — 7.180 MHz");
  });
});

describe("the logging operator reaches the roster row", () => {
  const ownerRow = (extra: Record<string, unknown>) => ({
    checkInId: uuid(42),
    callsign: "W1AW",
    addedAt: "2026-09-02T00:00:00Z",
    addedBy: uuid(200),
    source: "staff" as const,
    signalReport: null,
    staying: "in-and-out" as const,
    name: null,
    location: null,
    grid: null,
    precedence: "routine" as const,
    traffic: null,
    notes: null,
    publicNote: null,
    via: null,
    relayedBy: null,
    worked: false,
    version: 1,
    corrections: [],
    ...extra,
  });

  it("carries addedByCallsign from the owner snapshot row onto the display row", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot({ ...summary(), roster: [ownerRow({ addedByCallsign: "K0LOG" })] } as never);
    expect(selectRoster(store.getState())[0].addedByCallsign).toBe("K0LOG");
  });

  it("folds a snapshot row with no addedByCallsign key to null", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot({ ...summary(), roster: [ownerRow({})] } as never);
    expect(selectRoster(store.getState())[0].addedByCallsign).toBeNull();
  });

  it("carries a live add's addedByCallsign onto the display row", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot({ ...summary(), roster: [] } as never);
    store.getState().applyEvent({
      seq: 99,
      kind: "checkin.added",
      actorId: uuid(200),
      at: "2026-09-02T00:00:00Z",
      payload: { checkInId: uuid(43), callsign: "N1CCK", source: "staff", addedByCallsign: "K0LOG" },
    } as never);
    expect(selectRoster(store.getState()).find((row) => row.key === uuid(43))?.addedByCallsign).toBe("K0LOG");
  });
});

describe("the relaying station reaches the roster row", () => {
  it("carries relayedBy from the folded entry onto the display row", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot({
      ...summary(),
      roster: [
        {
          checkInId: uuid(42),
          callsign: "W1AW",
          addedAt: "2026-09-02T00:00:00Z",
          addedBy: null,
          source: "staff" as const,
          signalReport: null,
          staying: "in-and-out" as const,
          name: null,
          location: null,
          grid: null,
          precedence: "routine" as const,
          traffic: null,
          notes: null,
          publicNote: null,
          via: null,
          relayedBy: "W3REL",
          worked: false,
          version: 1,
          corrections: [],
        },
      ],
    } as never);
    const rows = selectRoster(store.getState());
    expect(rows[0].relayedBy).toBe("W3REL");
  });

  it("folds a snapshot entry with no relayedBy key to null, not to a blank string", () => {
    // The PUBLIC snapshot never carries the key, and neither does an older
    // entry. Both mean NOT RELAYED, and the row must say so by being
    // null rather than by rendering an empty relay line.
    const store = createSessionStore();
    store.getState().seedFromSnapshot({
      ...summary(),
      roster: [
        {
          checkInId: uuid(42),
          callsign: "W1AW",
          addedAt: "2026-09-02T00:00:00Z",
          addedBy: null,
          source: "staff" as const,
          signalReport: null,
          staying: "in-and-out" as const,
          name: null,
          location: null,
          grid: null,
          precedence: "routine" as const,
          traffic: null,
          notes: null,
          publicNote: null,
          via: null,
          worked: false,
          version: 1,
          corrections: [],
        },
      ],
    } as never);
    const rows = selectRoster(store.getState());
    expect(rows[0].relayedBy).toBeNull();
  });

  it("shows the operator's own answer on the optimistic row before the echo lands", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary() as never);
    store
      .getState()
      .addPending("ce-1", "K9XYZ", null, "in-and-out", "staff", null, "W3REL");
    const [pending] = selectRoster(store.getState()).filter((entry) => entry.optimistic);
    expect(pending?.relayedBy).toBe("W3REL");
  });
});

describe("the live-event tap", () => {
  function seeded() {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary());
    return store;
  }

  it("hears each live delta after the fold, with the roster as it was before it", () => {
    const store = seeded();
    const heard: { kind: string; beforeLength: number; afterLength: number }[] = [];
    store.getState().subscribeLiveEvents((event, before) => {
      heard.push({
        kind: event.kind,
        beforeLength: before.session.roster.length,
        afterLength: store.getState().session.roster.length,
      });
    });
    store.getState().applyEvent(checkinEvent(2, 10, "W1AW"));

    expect(heard).toEqual([{ kind: "checkin.added", beforeLength: 0, afterLength: 1 }]);
  });

  it("never hears a catch-up batch or a snapshot reseed", () => {
    const store = seeded();
    const heard: string[] = [];
    store.getState().subscribeLiveEvents((event) => heard.push(event.kind));
    store.getState().applyCatchUp([checkinEvent(2, 10, "W1AW"), checkinEvent(3, 11, "K2ABC")]);
    store.getState().seedFromSnapshot(summary({ latestSeq: 9 }));

    expect(heard).toEqual([]);
  });

  it("stops hearing once unsubscribed", () => {
    const store = seeded();
    const heard: string[] = [];
    const stop = store.getState().subscribeLiveEvents((event) => heard.push(event.kind));
    store.getState().applyEvent(checkinEvent(2, 10, "W1AW"));
    stop();
    store.getState().applyEvent(checkinEvent(3, 11, "K2ABC"));

    expect(heard).toEqual(["checkin.added"]);
  });
});

// A control's response and the transport's snapshot are not the same kind of
// seed: the socket keeps folding while a control's request is in flight, so its
// response can be older than the fold, while a transport snapshot is the
// server's word after a gap and wins whatever it says.
describe("control seeds and the transport reset", () => {
  const ownerEntry = (n: number, callsign: string): SessionSummaryBody["roster"][number] => ({
    checkInId: uuid(n),
    callsign,
    addedAt: "2026-07-16T00:00:01Z",
    addedBy: uuid(200),
    source: "staff",
    staying: "in-and-out",
    precedence: "routine",
    worked: false,
    outcome: "none",
    attempts: 0,
    outcomeHistory: [],
    version: 1,
    corrections: [],
  });
  const rosterIds = (store: ReturnType<typeof createSessionStore>): string[] =>
    store.getState().session.roster.map((entry) => entry.checkInId);
  const FUTURE = "2999-01-01T00:00:00Z";

  it("an older control response changes nothing, so a check-in folded after it survives", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 10, viewerRole: "owner" }));
    store.getState().applyEvent(checkinEvent(11, 42, "W1AW", 8));
    store.getState().addPending(uuid(9), "K2ABC");
    store.getState().applyLock({ checkInId: uuid(42), holderCallsign: "W2BCD", expiresAt: FUTURE });
    store.getState().setViaStamp({ kind: "connection", connectionId: hfWay().id });
    const before = store.getState();

    // The older response no longer lists the stamped connection: an inert seed
    // must not judge the stamp against it.
    store
      .getState()
      .seedFromSnapshot(summary({ latestSeq: 10, viewerRole: "logger", connections: [] }));

    const after = store.getState();
    // The same state object, not an equal copy: a copy would wake every subscriber.
    expect(after).toBe(before);
    expect(rosterIds(store)).toEqual([uuid(42)]);
    expect(after.session.lastSeq).toBe(11);
    expect(after.session).toBe(before.session);
    expect(after.meta).toBe(before.meta);
    expect(after.next).toBe(before.next);
    expect(after.pending).toBe(before.pending);
    expect(after.locks).toBe(before.locks);
    expect(after.viaStamp).toEqual({ kind: "connection", connectionId: hfWay().id });
    expect(after.echoed.get(uuid(8))).toBe(uuid(42));
  });

  it("a control response at the fold's own seq applies, which is how a role change reaches meta", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 5, viewerRole: "owner" }));

    store
      .getState()
      .seedFromSnapshot(summary({ latestSeq: 5, viewerRole: "logger", roster: [ownerEntry(7, "N0CALL")] }));

    expect(store.getState().meta?.viewerRole).toBe("logger");
    expect(rosterIds(store)).toEqual([uuid(7)]);
  });

  it("a newer control response replaces the fold", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 5 }));

    store.getState().seedFromSnapshot(summary({ latestSeq: 7, roster: [ownerEntry(7, "N0CALL")] }));

    expect(store.getState().session.lastSeq).toBe(7);
    expect(rosterIds(store)).toEqual([uuid(7)]);
  });

  it("a delta a newer control response already covers folds nothing", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 5 }));
    store.getState().seedFromSnapshot(summary({ latestSeq: 7, roster: [ownerEntry(7, "N0CALL")] }));
    const seeded = store.getState().session;

    store.getState().applyEvent(checkinEvent(6, 42, "W1AW"));
    expect(store.getState().session).toBe(seeded);
  });

  it("a control seed keeps this console's pending check-in until its echo reconciles it", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");

    // The response already contains the station the echo will name.
    store.getState().seedFromSnapshot(summary({ latestSeq: 3, roster: [ownerEntry(42, "K2ABC")] }));
    expect(selectRoster(store.getState()).map((row) => [row.key, row.optimistic])).toEqual([
      [uuid(42), false],
      [uuid(9), true],
    ]);

    // The echo sits below the seeded cursor, so the fold ignores it; it still
    // reconciles the pending row.
    store.getState().applyEvent(checkinEvent(2, 42, "K2ABC", 9));
    const after = store.getState();
    expect(after.pending.size).toBe(0);
    expect(after.session.lastSeq).toBe(3);
    expect(selectRoster(after).map((row) => [row.key, row.optimistic])).toEqual([
      [uuid(42), false],
    ]);
    // The bar confirms its own check-in from this record, so an echo the fold
    // ignores must still be recorded.
    expect(after.echoed.get(uuid(9))).toBe(uuid(42));
  });

  it("a catch-up echo below a control seed's cursor still reconciles this console's check-in", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().addPending(uuid(9), "K2ABC");
    // A control's response lands while the reconnect's gap fetch is in flight,
    // so the gap it returns sits at or below the seeded cursor.
    store.getState().seedFromSnapshot(summary({ latestSeq: 3, roster: [ownerEntry(42, "K2ABC")] }));

    store.getState().applyCatchUp([checkinEvent(2, 42, "K2ABC", 9)]);

    const after = store.getState();
    expect(after.session.lastSeq).toBe(3);
    expect(after.pending.size).toBe(0);
    expect(selectRoster(after).map((row) => [row.key, row.optimistic])).toEqual([
      [uuid(42), false],
    ]);
    expect(after.echoed.get(uuid(9))).toBe(uuid(42));
  });

  it("a control seed keeps another operator's edit lock", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 1, roster: [ownerEntry(42, "W1AW")] }));
    store.getState().applyLock({ checkInId: uuid(42), holderCallsign: "W2BCD", expiresAt: FUTURE });

    store.getState().seedFromSnapshot(summary({ latestSeq: 4, roster: [ownerEntry(42, "W1AW")] }));

    expect(store.getState().locks.get(uuid(42))?.holderCallsign).toBe("W2BCD");
    expect(selectRoster(store.getState())[0]?.lockedBy).toBe("W2BCD");
  });

  it("a control seed keeps the record of this console's echoed check-ins", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().applyEvent(checkinEvent(2, 42, "K2ABC", 9));

    store.getState().seedFromSnapshot(summary({ latestSeq: 4, roster: [ownerEntry(42, "K2ABC")] }));

    expect(store.getState().echoed.get(uuid(9))).toBe(uuid(42));
  });

  it("the transport reset applies a snapshot below the fold (the stale-cursor recovery)", () => {
    const store = createSessionStore();
    store
      .getState()
      .resetFromSnapshot(summary({ latestSeq: 20, viewerRole: "owner", roster: [ownerEntry(42, "W1AW")] }));

    store
      .getState()
      .resetFromSnapshot(summary({ latestSeq: 5, viewerRole: "logger", roster: [ownerEntry(7, "N0CALL")] }));

    expect(store.getState().session.lastSeq).toBe(5);
    expect(rosterIds(store)).toEqual([uuid(7)]);
    expect(store.getState().meta?.viewerRole).toBe("logger");
  });

  it("the transport reset clears pending check-ins and edit locks", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 1, roster: [ownerEntry(42, "W1AW")] }));
    store.getState().addPending(uuid(9), "K2ABC");
    store.getState().applyLock({ checkInId: uuid(42), holderCallsign: "W2BCD", expiresAt: FUTURE });

    store.getState().resetFromSnapshot(summary({ latestSeq: 5, roster: [ownerEntry(42, "W1AW")] }));

    const after = store.getState();
    expect(after.pending.size).toBe(0);
    expect(after.locks.size).toBe(0);
    expect(selectRoster(after).map((row) => [row.optimistic, row.lockedBy])).toEqual([
      [false, null],
    ]);
  });

  it("the transport reset keeps the echo record and a still-listed way-in stamp", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().applyEvent(checkinEvent(2, 42, "K2ABC", 9));
    store.getState().setViaStamp({ kind: "connection", connectionId: hfWay().id });

    store.getState().resetFromSnapshot(summary({ latestSeq: 5, roster: [ownerEntry(42, "K2ABC")] }));

    expect(store.getState().echoed.get(uuid(9))).toBe(uuid(42));
    expect(store.getState().viaStamp).toEqual({ kind: "connection", connectionId: hfWay().id });
  });

  it("the transport reset drops a way-in stamp whose connection the snapshot no longer lists", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 1 }));
    store.getState().setViaStamp({ kind: "connection", connectionId: hfWay().id });

    store
      .getState()
      .resetFromSnapshot(summary({ latestSeq: 5, connections: [{ ...hfWay(), id: uuid(0x99) }] }));

    expect(store.getState().viaStamp).toBeNull();
  });

  it("a control seed never moves the next station backwards", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 10 }));
    store.getState().applyNext({ type: "next", seq: 12, next: uuid(1), roundComplete: false });

    // Newer than the fold, older than the held frame: the fold moves, `next` does not.
    store.getState().seedFromSnapshot(summary({ latestSeq: 11, next: uuid(2) }));

    expect(store.getState().session.lastSeq).toBe(11);
    expect(store.getState().next).toEqual({ seq: 12, checkInId: uuid(1), roundComplete: false });
  });

  it("a control seed takes a next station at the held frame's seq", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 10 }));
    store.getState().applyNext({ type: "next", seq: 12, next: uuid(1), roundComplete: false });

    store.getState().seedFromSnapshot(summary({ latestSeq: 12, next: uuid(3), roundComplete: true }));
    expect(store.getState().next).toEqual({ seq: 12, checkInId: uuid(3), roundComplete: true });
  });

  it("the transport reset replaces the next station even when it is older", () => {
    const store = createSessionStore();
    store.getState().resetFromSnapshot(summary({ latestSeq: 10 }));
    store.getState().applyNext({ type: "next", seq: 12, next: uuid(1), roundComplete: true });

    store.getState().resetFromSnapshot(summary({ latestSeq: 11, next: uuid(2) }));

    expect(store.getState().next).toEqual({ seq: 11, checkInId: uuid(2), roundComplete: false });
  });
});

// Which path a seed takes is decided at the call site, so the call sites are
// fenced: a control that reached for the reset would bring the rollback back.
describe("who may reset the store", () => {
  const sourceRoot = (): string => {
    const testPath = expect.getState().testPath;
    if (!testPath) {
      throw new Error("vitest testPath unavailable — cannot locate src/");
    }
    return resolve(dirname(testPath), "..", "..");
  };
  const walk = (dir: string): readonly string[] =>
    readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
      const path = join(dir, entry.name);
      return entry.isDirectory() ? walk(path) : [path];
    });
  const sources = walk(sourceRoot())
    .filter((path) => /\.tsx?$/.test(path) && !/\.test\.tsx?$/.test(path))
    .map((path) => ({ name: relative(sourceRoot(), path), text: readFileSync(path, "utf8") }));
  const naming = (pattern: RegExp): string[] =>
    sources.filter((file) => pattern.test(file.text)).map((file) => file.name).sort();

  it("scans a non-trivial slice of the app", () => {
    expect(sources.length).toBeGreaterThan(50);
  });

  // Any mention, not only a call: an alias (`const hard = …resetFromSnapshot`)
  // reaches the reset without the call syntax.
  it("only the two transport paths name the reset", () => {
    expect(naming(/\bresetFromSnapshot\b/)).toEqual([
      "features/session/sessionSocket.ts",
      "features/session/sessionStore.ts",
      "features/session/useSessionStream.ts",
    ]);
  });

  it("the old guarded reseed helper is gone", () => {
    expect(naming(/\breseedUnlessBehind\b/)).toEqual([]);
  });
});

describe("the closer a seed carries", () => {
  it("names the operator from a closed summary's closedBy", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ lifecycle: "closed", closedAt: "t", closedBy: "W2XYZ" }));
    expect(store.getState().meta?.closer).toEqual({ kind: "operator", callsign: "W2XYZ" });
  });

  it("reads a closed summary's null closedBy as the automatic close when the summary says no operator closed it", () => {
    const store = createSessionStore();
    store
      .getState()
      .resetFromSnapshot(summary({ lifecycle: "closed", closedAt: "t", closedBy: null, closedAutomatically: true }));
    expect(store.getState().meta?.closer).toEqual({ kind: "automatic" });
  });

  it("knows no closer when an operator closed the net but the summary cannot name them", () => {
    // The closing account is gone, or holds no callsign: not the automatic close.
    const store = createSessionStore();
    store
      .getState()
      .seedFromSnapshot(summary({ lifecycle: "closed", closedAt: "t", closedBy: null, closedAutomatically: false }));
    expect(store.getState().meta?.closer).toEqual({ kind: "unknown" });
  });

  it("knows no closer from a closed summary whose closedBy is null and which carries no automatic flag", () => {
    // Only the server's own `true` makes the claim; an older server sends no flag.
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ lifecycle: "closed", closedAt: "t", closedBy: null }));
    expect(store.getState().meta?.closer).toEqual({ kind: "unknown" });
  });

  it("names the operator whatever the automatic flag says", () => {
    const store = createSessionStore();
    store
      .getState()
      .seedFromSnapshot(summary({ lifecycle: "closed", closedAt: "t", closedBy: "W2XYZ", closedAutomatically: false }));
    expect(store.getState().meta?.closer).toEqual({ kind: "operator", callsign: "W2XYZ" });
  });

  it("knows no closer from a live summary, whose closedBy is null", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ lifecycle: "closed", closedAt: "t", closedBy: "W2XYZ" }));
    store.getState().resetFromSnapshot(summary({ lifecycle: "live", closedBy: null }));
    expect(store.getState().meta?.closer).toEqual({ kind: "unknown" });
  });

  it("knows no closer from a closed summary that does not carry the key", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ lifecycle: "closed", closedAt: "t" }));
    expect(store.getState().meta?.closer).toEqual({ kind: "unknown" });
  });

  it("does not fold the closer from the session.closed event", () => {
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ lifecycle: "live", latestSeq: 3 }));
    store.getState().applyEvent({ seq: 4, kind: "session.closed", actorId: "x", at: "t", payload: {} } as Parameters<
      ReturnType<typeof store.getState>["applyEvent"]
    >[0]);
    expect(store.getState().session.lifecycle).toBe("closed");
    expect(store.getState().meta?.closer).toEqual({ kind: "unknown" });
  });
});
