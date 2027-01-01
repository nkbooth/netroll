// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ProblemError } from "../auth/authApi";
import { failureStands } from "../../test/decisionStatusProbe";
import { routedFetch } from "../../test/hangingFetch";
import type { RouteAnswer } from "../../test/hangingFetch";
import { REQUEST_TIMEOUT_MS } from "../../api/client";
import { useDecisionStatus } from "./decisionStatus";
import { createSessionStore } from "./sessionStore";
import type { SessionSummaryBody, WireEvent } from "./sessionWire";
import { SETTLE_MS, useArrangement } from "./useArrangement";
import type { ArrangementApi } from "./useArrangement";
import { jsonResponse } from "../../test/fetchStubs";

/**
 * The arrangement controller over a real store, a mocked API and a hand-driven
 * clock: what it shows, what it sends and when, and what a refusal does. Asserts
 * bodies, counts and orders, and which callsign channel 1 names, never a sentence.
 */

const CALLSIGNS: Record<string, string> = {
  A: "W1AW",
  B: "K2BBB",
  C: "N3CCC",
  D: "W4DDD",
  W: "K5WRK",
  X: "N6XXX",
  N: "W7NEW",
};

function row(checkInId: string, worked = false) {
  return {
    checkInId,
    callsign: CALLSIGNS[checkInId] ?? checkInId,
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: "acct-other",
    source: "staff",
    staying: "in-and-out",
    precedence: "routine",
    worked,
    outcome: worked ? "worked" : "none",
    attempts: worked ? 1 : 0,
    outcomeHistory: [],
    version: 1,
    corrections: [],
  };
}

interface Shape {
  readonly order: readonly string[];
  readonly worked?: readonly string[];
  readonly working?: string | null;
  readonly orderSeq?: number;
  readonly arranged?: boolean;
  readonly latestSeq?: number;
  readonly next?: string | null;
  readonly mode?: "manual" | "worked-sink";
}

function summary(shape: Shape): SessionSummaryBody {
  return {
    id: "s1",
    definitionId: "d1",
    definitionVersion: 1,
    lifecycle: "live",
    connections: [],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: shape.latestSeq ?? 10,
    participantCount: 0,
    workingCheckInId: shape.working ?? null,
    netNote: null,
    controlState: "active",
    viewerRole: "ncs",
    rosterOrderMode: shape.mode ?? "manual",
    orderSeq: shape.orderSeq ?? 3,
    arranged: shape.arranged ?? false,
    roster: shape.order.map((id) => row(id, shape.worked?.includes(id) ?? false)),
    next: shape.next ?? null,
    definition: { title: "T", connections: [], netCategory: "traffic", netType: "open" },
  } as unknown as SessionSummaryBody;
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** A clock the test winds by hand: `settle()` fires every live timer. */
function handClock() {
  const timers: { fn: () => void; ms: number; live: boolean }[] = [];
  return {
    schedule: (fn: () => void, ms: number) => {
      const timer = { fn, ms, live: true };
      timers.push(timer);
      return () => {
        timer.live = false;
      };
    },
    live: () => timers.filter((timer) => timer.live),
    settle: () => {
      for (const timer of timers.filter((candidate) => candidate.live)) {
        timer.live = false;
        timer.fn();
      }
    },
  };
}

const stale = () =>
  new ProblemError({ type: "/errors/stale-order", title: "Stale", status: 409 } as never);

function setup(shape: Shape) {
  const store = createSessionStore();
  store.getState().seedFromSnapshot(summary(shape));
  const clock = handClock();
  const arrange = vi.fn<ArrangementApi["arrangeRoster"]>();
  const getSession = vi.fn<ArrangementApi["getSession"]>();
  // The page's gate, which a test closes and then re-renders.
  const gate: { canArrange: boolean; refusal: string | null } = { canArrange: true, refusal: null };
  const hook = renderHook(() => {
    const status = useDecisionStatus();
    const arrangement = useArrangement({
      sessionId: "s1",
      store,
      status,
      canArrange: gate.canArrange,
      refusal: gate.refusal,
      api: { arrangeRoster: arrange, getSession },
      scheduleTimeout: clock.schedule,
    });
    return { status, arrangement };
  });
  const bodies = () => arrange.mock.calls.map(([, body]) => body);
  const shown = () => hook.result.current.arrangement.shownOrder ?? store.getState().session.roster.map((e) => e.checkInId);
  const stands = (): boolean =>
    failureStands(
      () => hook.result.current.status,
      () => hook.result.current.status.text,
    );
  return { store, clock, arrange, getSession, hook, bodies, shown, gate, stands };
}

const settle = async (clock: ReturnType<typeof handClock>) => {
  await act(async () => {
    clock.settle();
  });
};

describe("useArrangement: one PUT per settled move", () => {
  it("shows a step at once and sends it once the window passes, with the base and the token", async () => {
    const { clock, arrange, hook, bodies, shown } = setup({ order: ["A", "B", "C"], orderSeq: 4 });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));

    expect(shown()).toEqual(["B", "A", "C"]);
    expect(arrange).not.toHaveBeenCalled();
    expect(clock.live().map((timer) => timer.ms)).toEqual([SETTLE_MS]);
    expect(hook.result.current.status.text).toContain("W1AW");

    await settle(clock);

    expect(bodies()).toEqual([{ order: ["B", "A", "C"], expectedOrderSeq: 4 }]);
  });

  it("coalesces two steps on one station into one PUT with its final place", async () => {
    const { clock, arrange, hook, bodies } = setup({ order: ["A", "B", "C"] });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    act(() => hook.result.current.arrangement.step("A", "down"));
    // The second step restarts the window: the first timer is gone.
    expect(clock.live()).toHaveLength(1);
    await settle(clock);

    expect(bodies().map((body) => body.order)).toEqual([["B", "C", "A"]]);
  });

  it("coalesces a step on each of two stations into one PUT carrying both", async () => {
    const { clock, arrange, hook, bodies } = setup({ order: ["A", "B", "C", "D"] });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    act(() => hook.result.current.arrangement.step("D", "up"));
    await settle(clock);

    expect(bodies().map((body) => body.order)).toEqual([["B", "A", "D", "C"]]);
  });

  it("keeps every other pair's order when a station is moved again after another station's move", async () => {
    const { clock, arrange, hook, bodies, shown } = setup({ order: ["A", "B", "C", "D"] });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    act(() => hook.result.current.arrangement.step("C", "up"));
    expect(shown()).toEqual(["B", "C", "A", "D"]);
    act(() => hook.result.current.arrangement.step("A", "up"));

    expect(shown()).toEqual(["B", "A", "C", "D"]);
    await settle(clock);
    expect(bodies().map((body) => body.order)).toEqual([["B", "A", "C", "D"]]);
  });

  it("drops a waiting move, sends nothing and says why when arranging closes inside the window", async () => {
    const { clock, arrange, hook, shown, gate, stands } = setup({ order: ["A", "B", "C"] });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    gate.canArrange = false;
    gate.refusal = "closed";
    hook.rerender();
    await settle(clock);

    expect(arrange).not.toHaveBeenCalled();
    expect(hook.result.current.arrangement.intents).toEqual([]);
    expect(shown()).toEqual(["A", "B", "C"]);
    expect(hook.result.current.status.text).toBe("closed");
    expect(stands()).toBe(true);
  });

  it("drops a move waiting behind a flight when arranging closes before the response", async () => {
    const { clock, arrange, hook, gate } = setup({ order: ["A", "B", "C"] });
    const first = deferred<SessionSummaryBody>();
    arrange.mockReturnValueOnce(first.promise).mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);
    act(() => hook.result.current.arrangement.step("C", "up"));
    await settle(clock);
    gate.canArrange = false;
    gate.refusal = "closed";
    hook.rerender();
    await act(async () => first.resolve(summary({ order: ["B", "A", "C"], orderSeq: 11, arranged: true, latestSeq: 11 })));

    expect(arrange).toHaveBeenCalledTimes(1);
    expect(hook.result.current.arrangement.intents).toEqual([]);
  });

  it("sends a move still waiting in the window when the console unmounts", () => {
    const { arrange, hook, bodies } = setup({ order: ["A", "B", "C"], orderSeq: 4 });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    hook.unmount();

    expect(bodies()).toEqual([{ order: ["B", "A", "C"], expectedOrderSeq: 4 }]);
  });

  it("says so and records nothing when a move's anchor is not on the roster", () => {
    const { hook, clock } = setup({ order: ["A", "B", "C"] });

    act(() => hook.result.current.arrangement.move({ key: "A", anchor: { kind: "before", key: "gone" } }, "settle"));

    expect(hook.result.current.arrangement.intents).toEqual([]);
    expect(clock.live()).toEqual([]);
    expect(hook.result.current.status.text).toContain("W1AW");
  });

  it("names both stations when a chain asks for the place the station already has; a drop there says nothing", () => {
    const { hook, clock } = setup({ order: ["A", "B", "C"] });

    act(() => hook.result.current.arrangement.move({ key: "B", anchor: { kind: "after", key: "A" } }, "now"));
    expect(hook.result.current.status.text).toBe("");

    act(() => hook.result.current.arrangement.move({ key: "B", anchor: { kind: "after", key: "A" } }, "settle"));
    expect(hook.result.current.arrangement.intents).toEqual([]);
    expect(clock.live()).toEqual([]);
    expect(hook.result.current.status.text).toContain("K2BBB");
    expect(hook.result.current.status.text).toContain("W1AW");
  });

  it("sends a drop at once, carrying a step still waiting in the window", async () => {
    const { clock, arrange, hook, bodies } = setup({ order: ["A", "B", "C", "D"] });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    await act(async () => hook.result.current.arrangement.move({ key: "D", anchor: { kind: "top" } }, "now"));

    expect(bodies().map((body) => body.order)).toEqual([["D", "B", "A", "C"]]);
    expect(clock.live()).toEqual([]);
  });

  it("shows a step made while a PUT is in flight at once, and sends it only after the response", async () => {
    const { store, clock, arrange, hook, bodies, shown } = setup({ order: ["A", "B", "C"], orderSeq: 3 });
    const first = deferred<SessionSummaryBody>();
    arrange.mockReturnValueOnce(first.promise).mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);
    act(() => hook.result.current.arrangement.step("C", "up"));
    await settle(clock);

    expect(shown()).toEqual(["B", "C", "A"]);
    expect(arrange).toHaveBeenCalledTimes(1);

    await act(async () => first.resolve(summary({ order: ["B", "A", "C"], orderSeq: 11, arranged: true, latestSeq: 11 })));
    await settle(clock);

    expect(store.getState().session.orderSeq).toBe(11);
    expect(bodies()).toEqual([
      { order: ["B", "A", "C"], expectedOrderSeq: 3 },
      { order: ["B", "C", "A"], expectedOrderSeq: 11 },
    ]);
  });

  it("reads the token and the base when the PUT is built: a newcomer lands at the end unshifted", async () => {
    const { store, clock, arrange, hook, bodies } = setup({ order: ["A", "B", "C"], orderSeq: 3, latestSeq: 10 });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    act(() =>
      store.getState().applyEvent({
        seq: 11,
        kind: "checkin.added",
        at: "2026-07-16T00:01:00Z",
        actorId: "acct-other",
        payload: { checkInId: "N", callsign: "W7NEW" },
      } as unknown as WireEvent),
    );
    const tokenAfterFold = store.getState().session.orderSeq;
    await settle(clock);

    expect(bodies()).toEqual([{ order: ["B", "A", "C", "N"], expectedOrderSeq: tokenAfterFold }]);
  });

  it("drops an intent whose anchor left during the window and still sends the others", async () => {
    const { store, clock, arrange, hook, bodies } = setup({ order: ["A", "B", "C", "D"], latestSeq: 10 });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.move({ key: "A", anchor: { kind: "after", key: "C" } }, "settle"));
    act(() => hook.result.current.arrangement.move({ key: "D", anchor: { kind: "top" } }, "settle"));
    act(() =>
      store.getState().applyEvent({
        seq: 11,
        kind: "checkin.removed",
        at: "2026-07-16T00:01:00Z",
        actorId: "acct-other",
        payload: { checkInId: "C" },
      } as unknown as WireEvent),
    );
    await settle(clock);

    expect(bodies().map((body) => body.order)).toEqual([["D", "A", "B"]]);
    expect(hook.result.current.status.text).toContain("W1AW");
  });

  it("never sends the displayed order: the body is the base permutation under worked-sink", async () => {
    // Base [X, A, B] with X worked shows [A, B | X].
    const { clock, arrange, hook, bodies } = setup({ order: ["X", "A", "B"], worked: ["X"], mode: "worked-sink" });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("B", "up"));
    await settle(clock);

    expect(bodies().map((body) => body.order)).toEqual([["X", "B", "A"]]);
  });

  it("shifts the working station by one place only when the moved station crosses it", async () => {
    const { clock, arrange, hook, bodies } = setup({ order: ["A", "W", "B", "C"], working: "W" });
    arrange.mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);

    expect(bodies().map((body) => body.order)).toEqual([["W", "B", "A", "C"]]);
  });

  it("says an edge and records nothing at the last place of the group", async () => {
    const { clock, arrange, hook, shown } = setup({ order: ["A", "X", "B"], worked: ["X"], mode: "worked-sink" });

    act(() => hook.result.current.arrangement.step("B", "down"));
    await settle(clock);

    expect(hook.result.current.arrangement.intents).toEqual([]);
    expect(shown()).toEqual(["A", "X", "B"]);
    expect(arrange).not.toHaveBeenCalled();
    expect(hook.result.current.status.text).toContain("K2BBB");
  });

  it("sends nothing for To top on the first station or To bottom on the last", async () => {
    const { clock, arrange, hook } = setup({ order: ["A", "B", "C"] });

    act(() => hook.result.current.arrangement.move({ key: "A", anchor: { kind: "top" } }, "settle"));
    act(() => hook.result.current.arrangement.move({ key: "C", anchor: { kind: "bottom" } }, "now"));
    await settle(clock);

    expect(arrange).not.toHaveBeenCalled();
  });
});

describe("useArrangement: the response", () => {
  it("seeds a 200 and clears the intents it carried without the order changing", async () => {
    const { store, clock, arrange, hook, shown } = setup({ order: ["A", "B", "C"], next: "A" });
    arrange.mockResolvedValue(summary({ order: ["B", "A", "C"], orderSeq: 11, arranged: true, latestSeq: 11, next: "B" }));

    act(() => hook.result.current.arrangement.step("A", "down"));
    const during = shown();
    await settle(clock);

    expect(during).toEqual(["B", "A", "C"]);
    expect(shown()).toEqual(["B", "A", "C"]);
    expect(hook.result.current.arrangement.intents).toEqual([]);
    expect(hook.result.current.arrangement.shownOrder).toBeNull();
    expect(store.getState().session.arranged).toBe(true);
    // Next moved to K2BBB: channel 1 names the new next.
    expect(hook.result.current.status.text).toContain("K2BBB");
  });
});

describe("useArrangement: what the response adds to channel 1", () => {
  it("adds to the move's line on the first arrangement, and nothing when next and arranged are unchanged", async () => {
    const first = setup({ order: ["A", "B", "C"], next: "C", arranged: false });
    first.arrange.mockResolvedValue(summary({ order: ["B", "A", "C"], orderSeq: 11, arranged: true, latestSeq: 11, next: "C" }));
    act(() => first.hook.result.current.arrangement.step("A", "down"));
    const firstLine = first.hook.result.current.status.text;
    await settle(first.clock);
    expect(first.hook.result.current.status.text).not.toBe(firstLine);
    expect(first.hook.result.current.status.text.startsWith(firstLine)).toBe(true);

    const again = setup({ order: ["A", "B", "C"], next: "C", arranged: true });
    again.arrange.mockResolvedValue(summary({ order: ["B", "A", "C"], orderSeq: 11, arranged: true, latestSeq: 11, next: "C" }));
    act(() => again.hook.result.current.arrangement.step("A", "down"));
    const againLine = again.hook.result.current.status.text;
    await settle(again.clock);
    expect(again.hook.result.current.status.text).toBe(againLine);
  });

  it("puts the new next beside the move that landed, not a move made since", async () => {
    const { clock, arrange, hook } = setup({ order: ["A", "B", "C", "D"], next: "A", arranged: true });
    const first = deferred<SessionSummaryBody>();
    arrange.mockReturnValueOnce(first.promise).mockReturnValue(new Promise(() => {}));

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);
    act(() => hook.result.current.arrangement.step("D", "up"));
    await act(async () =>
      first.resolve(summary({ order: ["B", "A", "C", "D"], orderSeq: 11, arranged: true, latestSeq: 11, next: "B" })),
    );

    expect(hook.result.current.status.text).toContain("W1AW");
    expect(hook.result.current.status.text).not.toContain("W4DDD");
  });

  it("releases the flight when the response cannot be seeded, so the next move is sent", async () => {
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      const { clock, arrange, hook, stands } = setup({ order: ["A", "B", "C"] });
      arrange.mockResolvedValueOnce(null as never).mockReturnValue(new Promise(() => {}));

      act(() => hook.result.current.arrangement.step("A", "down"));
      await settle(clock);
      expect(hook.result.current.arrangement.intents).toEqual([]);
      expect(stands()).toBe(true);
      expect(logged).toHaveBeenCalled();

      act(() => hook.result.current.arrangement.step("C", "up"));
      await settle(clock);
      expect(arrange).toHaveBeenCalledTimes(2);
    } finally {
      logged.mockRestore();
    }
  });
});

describe("useArrangement: refusals", () => {
  it("refuses a move made while the refused order's refetch is out, showing and sending nothing", async () => {
    const { clock, arrange, getSession, hook, shown } = setup({ order: ["A", "B", "C", "D"] });
    const refetch = deferred<SessionSummaryBody>();
    arrange.mockRejectedValueOnce(stale()).mockReturnValue(new Promise(() => {}));
    getSession.mockReturnValue(refetch.promise);

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);
    await act(async () => hook.result.current.arrangement.move({ key: "D", anchor: { kind: "top" } }, "now"));

    expect(shown()[0]).not.toBe("D");
    expect(hook.result.current.status.text).toContain("W4DDD");

    await act(async () => refetch.resolve(summary({ order: ["A", "B", "C", "D"], orderSeq: 12, latestSeq: 12 })));
    await settle(clock);
    expect(arrange).toHaveBeenCalledTimes(1);
    expect(shown()).toEqual(["A", "B", "C", "D"]);
  });


  it("on a 409 refetches once, seeds it, drops the intents and sends nothing again", async () => {
    const { clock, arrange, getSession, hook, shown, stands } = setup({ order: ["A", "B", "C"] });
    arrange.mockRejectedValueOnce(stale()).mockResolvedValue(summary({ order: ["A", "B", "C"] }));
    getSession.mockResolvedValue(summary({ order: ["C", "A", "B"], orderSeq: 12, latestSeq: 12 }));

    act(() => hook.result.current.arrangement.step("A", "down"));
    const moveLine = hook.result.current.status.text;
    await settle(clock);
    await settle(clock);

    expect(arrange).toHaveBeenCalledTimes(1);
    expect(getSession).toHaveBeenCalledTimes(1);
    expect(hook.result.current.arrangement.intents).toEqual([]);
    expect(shown()).toEqual(["C", "A", "B"]);
    // The refusal replaced the move's line, names the station, and stands.
    expect(hook.result.current.status.text).not.toBe(moveLine);
    expect(hook.result.current.status.text).toContain("W1AW");
    expect(stands()).toBe(true);
  });

  it("drops the intents queued behind a flight on its 409, with one refetch", async () => {
    const { clock, arrange, getSession, hook, shown } = setup({ order: ["A", "B", "C"] });
    const first = deferred<SessionSummaryBody>();
    arrange.mockReturnValueOnce(first.promise);
    getSession.mockResolvedValue(summary({ order: ["A", "B", "C"], orderSeq: 12, latestSeq: 12 }));

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);
    act(() => hook.result.current.arrangement.step("C", "up"));
    await act(async () => first.reject(stale()));
    await settle(clock);

    expect(arrange).toHaveBeenCalledTimes(1);
    expect(getSession).toHaveBeenCalledTimes(1);
    expect(hook.result.current.arrangement.intents).toEqual([]);
    expect(shown()).toEqual(["A", "B", "C"]);
  });

  it("shows a move that landed behind a lost response once the 409's refetch says so", async () => {
    const { clock, arrange, getSession, hook, shown } = setup({ order: ["A", "B", "C"] });
    arrange.mockRejectedValue(stale());
    getSession.mockResolvedValue(summary({ order: ["B", "A", "C"], orderSeq: 11, arranged: true, latestSeq: 11 }));

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);

    expect(shown()).toEqual(["B", "A", "C"]);
    expect(arrange).toHaveBeenCalledTimes(1);
  });

  it("keeps the fold and throws nothing when the refetch after a 409 is itself refused", async () => {
    const { store, clock, arrange, getSession, hook, shown, stands } = setup({ order: ["A", "B", "C"], orderSeq: 3 });
    arrange.mockRejectedValue(stale());
    getSession.mockRejectedValue(new ProblemError({ type: "/errors/internal", title: "x", status: 500 } as never));

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);

    expect(hook.result.current.arrangement.intents).toEqual([]);
    expect(shown()).toEqual(["A", "B", "C"]);
    expect(store.getState().session.orderSeq).toBe(3);
    expect(stands()).toBe(true);
  });

  it("on any other refusal drops the intents and refetches once", async () => {
    const { clock, arrange, getSession, hook, stands } = setup({ order: ["A", "B", "C"] });
    arrange.mockRejectedValue(
      new ProblemError({ type: "/errors/validation", title: "Bad", status: 400 } as never),
    );
    getSession.mockResolvedValue(summary({ order: ["A", "B", "C"] }));

    act(() => hook.result.current.arrangement.step("A", "down"));
    const moveLine = hook.result.current.status.text;
    await settle(clock);

    expect(getSession).toHaveBeenCalledTimes(1);
    expect(hook.result.current.arrangement.intents).toEqual([]);
    expect(hook.result.current.status.text).not.toBe(moveLine);
    expect(stands()).toBe(true);
  });
});

// The socket keeps folding while the PUT is in flight, and other operators keep
// editing: the 200 must not take either back.
describe("useArrangement: the 200 against the live fold", () => {
  const folded = (seq: number): WireEvent => ({
    seq,
    kind: "checkin.added",
    actorId: "acct-other",
    at: "2026-07-16T00:00:05Z",
    payload: { checkInId: "N", callsign: CALLSIGNS.N! },
  });

  it("keeps a check-in folded after the response was built, and still releases the flight", async () => {
    const { store, clock, arrange, hook } = setup({ order: ["A", "B", "C"], latestSeq: 10 });
    const response = deferred<SessionSummaryBody>();
    arrange.mockReturnValue(response.promise);

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);
    // In socket order: the move's own echo (the response's seq), then a later check-in.
    act(() =>
      store.getState().applyEvent({
        seq: 11,
        kind: "roster.arranged",
        actorId: "acct-ncs",
        at: "2026-07-16T00:00:04Z",
        payload: { order: ["B", "A", "C"], arranged: true },
      }),
    );
    act(() => store.getState().applyEvent(folded(12)));
    await act(async () =>
      response.resolve(summary({ order: ["B", "A", "C"], orderSeq: 11, arranged: true, latestSeq: 11 })),
    );

    expect(store.getState().session.lastSeq).toBe(12);
    expect(store.getState().session.roster.map((entry) => entry.checkInId)).toEqual(["B", "A", "C", "N"]);
    expect(hook.result.current.arrangement.intents).toEqual([]);
  });

  it("keeps another operator's edit lock through a newer 200", async () => {
    const { store, clock, arrange, hook } = setup({ order: ["A", "B", "C"], latestSeq: 10 });
    arrange.mockResolvedValue(summary({ order: ["B", "A", "C"], orderSeq: 11, arranged: true, latestSeq: 11 }));
    act(() =>
      store.getState().applyLock({ checkInId: "C", holderCallsign: "W2BCD", expiresAt: "2999-01-01T00:00:00Z" }),
    );

    act(() => hook.result.current.arrangement.step("A", "down"));
    await settle(clock);

    expect(store.getState().session.lastSeq).toBe(11);
    expect(store.getState().locks.get("C")?.holderCallsign).toBe("W2BCD");
  });
});

// A server that never answers: the real API module's bound lets the flight and
// the refetch go, so the console is not left showing moves it never sends.
describe("useArrangement: a request that never answers", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  function setupUnanswered(shape: Shape, refetch: () => RouteAnswer) {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const fetchMock = routedFetch((url, init) =>
      init?.method === "PUT" ? "hang" : url === "/api/net-sessions/s1" ? refetch() : "hang",
    );
    vi.stubGlobal("fetch", fetchMock);
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary(shape));
    const clock = handClock();
    const hook = renderHook(() => {
      const status = useDecisionStatus();
      const arrangement = useArrangement({
        sessionId: "s1",
        store,
        status,
        canArrange: true,
        refusal: null,
        scheduleTimeout: clock.schedule,
      });
      return { status, arrangement };
    });
    const puts = () => fetchMock.mock.calls.filter(([, init]) => init?.method === "PUT").length;
    const refetches = () => fetchMock.mock.calls.filter(([url]) => url === "/api/net-sessions/s1").length;
    const stands = (): boolean =>
      failureStands(
        () => hook.result.current.status,
        () => hook.result.current.status.text,
      );
    const elapse = async (ms: number) => {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(ms);
      });
    };
    return { store, clock, hook, puts, refetches, stands, elapse };
  }

  it("lets a hung PUT and its hung refetch go, then sends the next move", async () => {
    const s = setupUnanswered({ order: ["A", "B", "C"] }, () => "hang");

    act(() => s.hook.result.current.arrangement.step("A", "down"));
    await settle(s.clock);
    expect(s.puts()).toBe(1);

    // The move is shown while its PUT is out.
    expect(s.hook.result.current.arrangement.shownOrder).toEqual(["B", "A", "C"]);

    await s.elapse(REQUEST_TIMEOUT_MS);
    expect(s.refetches()).toBe(1);
    expect(s.stands()).toBe(true);
    // The PUT's failure stops standing, so only the refetch's own report can stand next.
    act(() => s.hook.result.current.status.liftHold());
    expect(s.stands()).toBe(false);
    await s.elapse(REQUEST_TIMEOUT_MS);

    expect(s.stands()).toBe(true);
    // No order of the console's own: the roster draws the fold's.
    expect(s.hook.result.current.arrangement.shownOrder).toBeNull();
    expect(s.store.getState().session.roster.map((entry) => entry.checkInId)).toEqual(["A", "B", "C"]);
    expect(s.hook.result.current.arrangement.intents).toEqual([]);

    act(() => s.hook.result.current.arrangement.step("B", "down"));
    await settle(s.clock);
    expect(s.puts()).toBe(2);
  });

  it("seeds the refetch that answers after a hung PUT, then sends the next move", async () => {
    const s = setupUnanswered({ order: ["A", "B", "C"] }, () =>
      jsonResponse(200, summary({ order: ["C", "A", "B"], orderSeq: 12, latestSeq: 12 })),
    );

    act(() => s.hook.result.current.arrangement.step("A", "down"));
    await settle(s.clock);
    await s.elapse(REQUEST_TIMEOUT_MS);

    expect(s.store.getState().session.orderSeq).toBe(12);
    expect(s.hook.result.current.arrangement.intents).toEqual([]);
    // The refetch answered, but the move was still lost: that is said.
    expect(s.stands()).toBe(true);

    act(() => s.hook.result.current.arrangement.step("A", "down"));
    await settle(s.clock);
    expect(s.puts()).toBe(2);
  });
});
