// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useRosterAnnouncements } from "../../ui/a11y/rosterAnnouncements";
import type { ViewerRole } from "./capabilities";
import { createSessionStore } from "./sessionStore";
import type { SessionSummaryBody, WireEvent } from "./sessionWire";
import { useRosterDigest } from "./useRosterDigest";

/**
 * The roster digest over a real store and fake timers: which frames it hears,
 * whose, when it speaks, and what it names. Asserts the callsigns and counts
 * the region carries, never its sentences.
 */

const ME = "acct-me";
const OTHER = "acct-other";
const PARTICIPANT = "acct-participant";

function row(checkInId: string, callsign: string, extra: Record<string, unknown> = {}) {
  return {
    checkInId,
    callsign,
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: OTHER,
    source: "staff",
    staying: "in-and-out",
    precedence: "routine",
    worked: false,
    outcome: "none",
    attempts: 0,
    outcomeHistory: [],
    version: 1,
    corrections: [],
    ...extra,
  };
}

function summary(overrides: Record<string, unknown> = {}): SessionSummaryBody {
  return {
    id: "s1",
    definitionId: "d1",
    definitionVersion: 1,
    lifecycle: "live",
    connections: [],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 1,
    participantCount: 0,
    workingCheckInId: null,
    netNote: null,
    controlState: "active",
    viewerRole: "logger",
    roster: [row("ci-a", "W1AW"), row("ci-b", "K2ABC")],
    next: "ci-a",
    definition: { title: "T", connections: [], netCategory: "traffic", netType: "open" },
    ...overrides,
  } as unknown as SessionSummaryBody;
}

let seq = 1;
/** A live event; `actorId: null` sends none, as an actor-less frame does. */
function event(kind: WireEvent["kind"], payload: Record<string, unknown>, actorId: string | null = OTHER): WireEvent {
  seq += 1;
  return { seq, kind, at: "2026-07-16T00:01:00Z", payload, ...(actorId === null ? {} : { actorId }) } as WireEvent;
}

const added = (checkInId: string, callsign: string, actorId: string | null = OTHER, extra = {}) =>
  event("checkin.added", { checkInId, callsign, ...extra }, actorId);

function setup(
  options: {
    role?: ViewerRole;
    barHoldsText?: boolean;
    snapshot?: Record<string, unknown>;
    /** `null` is the account not yet loaded. */
    accountId?: string | null;
  } = {},
) {
  seq = 1;
  const store = createSessionStore();
  store.getState().seedFromSnapshot(summary({ viewerRole: options.role ?? "logger", ...options.snapshot }));
  store.getState().setConnection("live");
  const hook = renderHook(
    (props: { barHoldsText: boolean }) =>
      useRosterDigest({
        store,
        accountId: options.accountId === undefined ? ME : options.accountId,
        viewerRole: options.role ?? "logger",
        barHoldsText: props.barHoldsText,
      }),
    { initialProps: { barHoldsText: options.barHoldsText ?? false } },
  );
  const apply = (e: WireEvent) => act(() => store.getState().applyEvent(e));
  const advance = (ms: number) => act(() => vi.advanceTimersByTime(ms));
  return { store, hook, apply, advance, text: () => hook.result.current.text, seq: () => hook.result.current.seq };
}

/** Changes the page's Roster announcements setting, as the menu does. */
function setSetting(value: "all" | "arrivals" | "off"): void {
  const { result } = renderHook(() => useRosterAnnouncements());
  act(() => result.current[1](value));
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  window.localStorage.clear();
});

describe("useRosterDigest — whose frames", () => {
  it("never announces this account's own check-in", () => {
    const s = setup();
    s.apply(added("ci-c", "N1CCK", ME));
    s.advance(10_000);
    expect(s.text()).toBe("");
  });

  it("never announces an actor-less echo of this console's own pending check-in", () => {
    const s = setup();
    act(() => s.store.getState().addPending("ce-1", "N1CCK"));
    s.apply(added("ci-c", "N1CCK", null, { clientEventId: "ce-1" }));
    s.advance(10_000);
    expect(s.text()).toBe("");
  });

  it("announces a participant's self check-in", () => {
    const s = setup();
    s.apply(added("ci-c", "N1CCK", PARTICIPANT, { source: "self" }));
    s.advance(3_000);
    expect(s.text()).toContain("N1CCK");
  });

  it("announces no actor-stamped frame until this console's account is known, actor-less ones still", () => {
    const s = setup({ accountId: null });
    s.apply(added("ci-c", "N1CCK", ME));
    s.apply(added("ci-d", "W2XYZ", OTHER));
    s.apply(added("ci-e", "K9SELF", null, { source: "self" }));
    s.advance(10_000);
    expect(s.text()).toContain("K9SELF");
    expect(s.text()).not.toContain("W2XYZ");
    expect(s.text()).not.toContain("N1CCK");
  });

  it("announces nothing replayed by a catch-up after a drop, nor a snapshot reseed", () => {
    const s = setup();
    act(() => s.store.getState().applyCatchUp([added("ci-c", "N1CCK"), added("ci-d", "W2XYZ")]));
    act(() => s.store.getState().seedFromSnapshot(summary({ roster: [row("ci-e", "K9NEW")], latestSeq: 9 })));
    s.advance(10_000);
    expect(s.text()).toBe("");
  });

  it("announces nothing folded while the transport is not live", () => {
    const s = setup();
    act(() => s.store.getState().setConnection("catching-up"));
    s.apply(added("ci-c", "N1CCK"));
    s.advance(10_000);
    expect(s.text()).toBe("");
  });
});

describe("useRosterDigest — what it never names", () => {
  it("never announces another console's arrangement, even with every change announced and next moved by it", () => {
    const s = setup({ role: "net-control" });
    setSetting("all");
    s.apply(event("roster.arranged", { order: ["ci-b", "ci-a"], arranged: true }));
    // The arrangement moves the server's next; that is still nobody else's news.
    act(() => s.store.getState().applyNext({ type: "next", seq: 99, next: "ci-b", roundComplete: false }));
    s.advance(10_000);
    expect(s.store.getState().session.roster.map((entry) => entry.checkInId)).toEqual(["ci-b", "ci-a"]);
    expect(s.text()).toBe("");
    expect(s.seq()).toBe(0);
  });
});

describe("useRosterDigest — what it names", () => {
  it("names a removal from the roster as it was before the fold", () => {
    const s = setup();
    setSetting("all");
    s.apply(event("checkin.removed", { checkInId: "ci-b" }));
    s.advance(3_000);
    expect(s.text()).toContain("K2ABC");
  });

  it("says nothing of a station that arrives and leaves inside one batch", () => {
    const s = setup();
    setSetting("all");
    s.apply(added("ci-c", "N1CCK"));
    s.apply(event("checkin.removed", { checkInId: "ci-c" }));
    s.advance(10_000);
    expect(s.text()).toBe("");
  });

  it("counts a repeated flush as a new one, so the same words are heard again", () => {
    const s = setup();
    const five = (suffix: string): void =>
      ["K1", "K2", "K3", "K4", "K5"].forEach((prefix) => s.apply(added(`ci-${prefix}${suffix}`, `${prefix}${suffix}`)));
    five("AA");
    s.advance(3_000);
    const first = s.seq();
    expect(s.text()).toContain("5");
    five("BB");
    s.advance(3_000);
    expect(s.text()).toContain("5");
    expect(s.seq()).toBeGreaterThan(first);
  });

  it("replaces its text on each flush rather than adding to it", () => {
    const s = setup();
    s.apply(added("ci-c", "N1CCK"));
    s.advance(3_000);
    s.apply(added("ci-d", "W2XYZ"));
    s.advance(3_000);
    expect(s.text()).toContain("W2XYZ");
    expect(s.text()).not.toContain("N1CCK");
  });
});

describe("useRosterDigest — when it speaks", () => {
  it("flushes an arrival every 2 s for 12 s at the 10 s cap, counting not naming, then the rest on quiet", () => {
    const s = setup();
    const calls = ["K1AA", "K2AA", "K3AA", "K4AA", "K5AA", "K6AA", "K7AA"];
    calls.forEach((callsign, index) => {
      if (index > 0) {
        s.advance(2_000);
      }
      if (index === 5) {
        // 10 s after the first arrival the cap has spoken, whatever the quiet timer says.
        expect(s.text()).toContain("5");
        expect(calls.slice(0, 5).some((named) => s.text().includes(named))).toBe(false);
      }
      s.apply(added(`ci-${index}x`, callsign));
    });
    s.advance(3_000);
    expect(s.text()).toContain("K6AA");
    expect(s.text()).toContain("K7AA");
    expect(s.text()).not.toContain("5");
  });

  it("holds while the bar holds text, and speaks 3 s after it empties", () => {
    const s = setup({ barHoldsText: true });
    s.apply(added("ci-c", "N1CCK"));
    s.advance(30_000);
    expect(s.text()).toBe("");
    s.hook.rerender({ barHoldsText: false });
    s.advance(2_999);
    expect(s.text()).toBe("");
    s.advance(1);
    expect(s.text()).toContain("N1CCK");
  });

  it("drops a batch in progress when the setting goes off", () => {
    const s = setup();
    s.apply(added("ci-c", "N1CCK"));
    setSetting("off");
    setSetting("arrivals");
    s.advance(10_000);
    expect(s.text()).toBe("");
  });
});

describe("useRosterDigest — under all", () => {
  function allSetup(role: ViewerRole, snapshot: Record<string, unknown> = {}) {
    window.localStorage.setItem("netroll.rosterAnnouncements", "all");
    return setup({ role, snapshot });
  }

  it("tells a Logger the NCS's advance once per batch, the latest", () => {
    const s = allSetup("logger");
    s.apply(event("station.worked-set", { checkInId: "ci-a" }));
    s.apply(event("cursor.moved", { checkInId: "ci-b" }));
    s.advance(3_000);
    expect(s.text()).toContain("K2ABC");
    expect(s.text()).not.toContain("W1AW");
  });

  it("does not tell an NCS another console's advance", () => {
    const s = allSetup("net-control");
    s.apply(event("station.worked-set", { checkInId: "ci-a" }));
    s.advance(10_000);
    expect(s.text()).toBe("");
  });

  it("never announces a late callbook fill, whatever it changed", () => {
    // The spine's never-announced list: lookup progress and late patches. An
    // enrichment is server-minted (no actorId), so it reads as another's.
    const s = allSetup("logger");
    s.apply(event("checkin.enriched", { checkInId: "ci-b", name: "Fred Lloyd", location: "Scottsdale, AZ", grid: "DM32af", source: "qrz" }, null));
    s.apply(event("checkin.enriched", { checkInId: "ci-a" }, null));
    s.advance(10_000);
    expect(s.text()).toBe("");
    expect(s.seq()).toBe(0);
  });

  it("says the next station when another console's precedence change moves it, and not when it does not", () => {
    const s = allSetup("net-control");
    s.apply(event("checkin.updated", { checkInId: "ci-b", callsign: "K2ABC", precedence: "priority", version: 2 }));
    act(() => s.store.getState().applyNext({ type: "next", seq: 99, next: "ci-b", roundComplete: false }));
    s.advance(3_000);
    expect(s.text()).toContain("K2ABC");

    const t = allSetup("net-control");
    t.apply(event("checkin.updated", { checkInId: "ci-b", callsign: "K2ABC", precedence: "priority", version: 2 }));
    t.advance(3_000);
    expect(t.text()).toBe("");
  });

  it("leaves out a moved next that is an Emergency, which the alert channel speaks", () => {
    const s = allSetup("net-control");
    s.apply(event("checkin.updated", { checkInId: "ci-b", callsign: "K2ABC", precedence: "emergency", version: 2 }));
    act(() => s.store.getState().applyNext({ type: "next", seq: 99, next: "ci-b", roundComplete: false }));
    s.advance(10_000);
    expect(s.text()).not.toContain("K2ABC");
    expect(s.seq()).toBe(0);
  });
});
