// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, render } from "@testing-library/react";
import type { ReactElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { StoreApi } from "zustand/vanilla";

import { useRosterAnnouncements } from "../../ui/a11y/rosterAnnouncements";
import { renderHook } from "@testing-library/react";
import {
  ALERT_HOLD_MS,
  ALERT_WINDOW_MS,
  CLEAR_THEN_WRITE_MS,
  alertText,
  connectionText,
} from "./alertQueue";
import type { AlertParts } from "./alertQueue";
import type { ViewerRole } from "./capabilities";
import { LiveChannelRegion } from "./LiveChannelRegion";
import { createSessionStore } from "./sessionStore";
import type { SessionStore } from "./sessionStore";
import type { SessionSummaryBody, WireEvent } from "./sessionWire";
import { useSessionAlerts } from "./useSessionAlerts";

/**
 * Channels 3 and 4 over a real store, fake timers and the real region: which
 * frames reach the alert region, whose, when it is written, and that a repeat
 * is a second write. Compares the region with the text function's output for
 * the expected parts, never with a sentence.
 */

const ME = "acct-me";
const OTHER = "acct-other";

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
    workingCheckInId: "ci-b",
    netNote: null,
    controlState: "active",
    viewerRole: "logger",
    roster: [
      row("ci-a", "W1AW"),
      row("ci-b", "K2ABC"),
      row("ci-c", "N3XYZ"),
      row("ci-e", "K3EMG", { precedence: "emergency" }),
    ],
    next: "ci-a",
    definition: { title: "T", connections: [], netCategory: "traffic", netType: "open" },
    ...overrides,
  } as unknown as SessionSummaryBody;
}

let seq = 1;
/** A live event; `actorId: null` sends none. */
function event(kind: WireEvent["kind"], payload: Record<string, unknown>, actorId: string | null = OTHER): WireEvent {
  seq += 1;
  return { seq, kind, at: "2026-07-16T00:01:00Z", payload, ...(actorId === null ? {} : { actorId }) } as WireEvent;
}

/** A full-field-set edit setting the station's precedence, as every edit carries it. */
function precedenceTo(
  checkInId: string,
  callsign: string,
  precedence: string,
  actorId: string | null = OTHER,
  extra: Record<string, unknown> = {},
): WireEvent {
  return event("checkin.updated", { checkInId, callsign, staying: "in-and-out", precedence, ...extra }, actorId);
}

/** A quarter of the clear gap: the tests' clock grid, and their sampling step. */
const STEP_MS = CLEAR_THEN_WRITE_MS / 4;

const emergencyParts = (...names: string[]): AlertParts => ({
  emergencies: { names, more: 0 },
  lostServer: false,
});
const LOST_PARTS: AlertParts = { emergencies: null, lostServer: true };

interface HarnessProps {
  readonly store: StoreApi<SessionStore>;
  readonly accountId: string | null;
  readonly viewerRole: ViewerRole | null;
}

function Harness({ store, accountId, viewerRole }: HarnessProps): ReactElement {
  const { alert, connection } = useSessionAlerts({ store, accountId, viewerRole });
  return (
    <>
      <LiveChannelRegion channel={4} line={alert} />
      <LiveChannelRegion channel={3} line={connection} />
    </>
  );
}

function setup(
  options: {
    role?: ViewerRole | null;
    /** `null` is the account not yet known. */
    accountId?: string | null;
    /** Leave the store at its initial `catching-up`, as a first load is. */
    firstLoad?: boolean;
    /** Mount on a store no snapshot has reached yet, as the pages do. */
    unseeded?: boolean;
  } = {},
) {
  seq = 1;
  const store = createSessionStore();
  if (options.unseeded !== true) {
    store.getState().seedFromSnapshot(summary());
  }
  if (options.firstLoad !== true) {
    store.getState().setConnection("live");
  }
  const view = render(
    <Harness
      store={store}
      accountId={options.accountId === undefined ? ME : options.accountId}
      viewerRole={options.role === undefined ? "logger" : options.role}
    />,
  );
  const region = (channel: 3 | 4): HTMLElement =>
    view.container.querySelector(`[data-channel="${channel}"]`) as HTMLElement;
  const apply = (e: WireEvent): void => act(() => store.getState().applyEvent(e));
  const connect = (state: "live" | "catching-up" | "out-of-sync"): void =>
    act(() => store.getState().setConnection(state));
  /**
   * One act per step: React commits between timers, as a browser does between
   * tasks. One act over the whole span would hold every commit to its end.
   */
  const advance = (ms: number): void => {
    for (let left = ms; left > 0; left -= STEP_MS) {
      act(() => {
        vi.advanceTimersByTime(Math.min(STEP_MS, left));
      });
    }
  };
  /** One coarse jump, for spans in which nothing is due to be written. */
  const jump = (ms: number): void => act(() => {
    vi.advanceTimersByTime(ms);
  });
  /**
   * Steps fake time in quarter clear-gaps for `ms`, sampling the region, and
   * returns every text it was written to: a change to a non-empty text, so a
   * repeat counts only if the region was emptied between.
   */
  const writes = (channel: 3 | 4, ms: number): string[] => {
    const seen: string[] = [];
    const step = STEP_MS;
    let last = region(channel).textContent ?? "";
    for (let elapsed = 0; elapsed < ms; elapsed += step) {
      advance(step);
      const now = region(channel).textContent ?? "";
      if (now !== "" && now !== last) {
        seen.push(now);
      }
      last = now;
    }
    return seen;
  };
  return { store, view, region, apply, connect, advance, jump, writes };
}

/** Long enough for any alert pending now, and its hold, to have been written. */
const SETTLE_MS = ALERT_WINDOW_MS + ALERT_HOLD_MS + CLEAR_THEN_WRITE_MS;

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  window.localStorage.clear();
});

describe("useSessionAlerts — what reaches the alert region", () => {
  it("writes another operator's change to Emergency after the window, and not before", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(ALERT_WINDOW_MS - STEP_MS);
    expect(s.region(4).textContent).toBe("");
    s.advance(STEP_MS + CLEAR_THEN_WRITE_MS);
    expect(s.region(4).textContent).toBe(alertText(emergencyParts("W1AW")));
  });

  it("writes a change to Emergency on the working station", () => {
    const s = setup();
    s.apply(precedenceTo("ci-b", "K2ABC", "emergency"));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("K2ABC"))]);
  });

  it("writes the move to out-of-sync", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(LOST_PARTS)]);
  });

  it("writes a change from Priority to Emergency", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "priority"));
    s.advance(SETTLE_MS);
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("writes a change to Emergency that carries no actor", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency", null));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("withdraws a pending Lost the server when the connection is live again before it is said", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.advance(ALERT_WINDOW_MS / 2);
    s.connect("live");
    expect(s.writes(4, SETTLE_MS * 2)).toEqual([]);
    expect(s.region(4).textContent).toBe("");
  });

  it("withdraws only Lost the server: an Emergency pending beside it is still said", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.connect("live");
    expect(s.writes(4, SETTLE_MS * 2)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("withdraws a Lost the server held behind an earlier alert, however long the hold", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(ALERT_WINDOW_MS + CLEAR_THEN_WRITE_MS);
    const first = alertText(emergencyParts("W1AW"));
    expect(s.region(4).textContent).toBe(first);
    // Inside the hold: the move is pending, not said.
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.advance(ALERT_HOLD_MS / 2);
    s.connect("live");
    expect(s.writes(4, SETTLE_MS * 2)).toEqual([]);
    expect(s.region(4).textContent).toBe(first);
  });

  it("says a Lost the server that was said, whatever the connection does afterwards", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.advance(SETTLE_MS);
    s.connect("live");
    s.advance(SETTLE_MS);
    expect(s.region(4).textContent).toBe(alertText(LOST_PARTS));
  });

  it("alerts a second loss after a first one was withdrawn", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.connect("live");
    s.advance(SETTLE_MS);
    expect(s.region(4).textContent).toBe("");
    s.connect("catching-up");
    s.connect("out-of-sync");
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(LOST_PARTS)]);
  });

  it("keeps the hold of the alert said before a withdrawn Lost the server", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(ALERT_WINDOW_MS + CLEAR_THEN_WRITE_MS);
    const first = alertText(emergencyParts("W1AW"));
    expect(s.region(4).textContent).toBe(first);
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.connect("live");
    s.apply(precedenceTo("ci-b", "K2ABC", "emergency"));
    // The window ends long before the hold: the hold, not the window, decides.
    s.advance(ALERT_HOLD_MS - ALERT_WINDOW_MS - CLEAR_THEN_WRITE_MS - STEP_MS);
    expect(s.region(4).textContent).toBe(first);
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("K2ABC"))]);
  });

  it("gives an alert queued after a withdrawal its own full window", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.advance(ALERT_WINDOW_MS / 4);
    s.connect("live");
    s.advance(ALERT_WINDOW_MS / 4);
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(ALERT_WINDOW_MS - STEP_MS);
    expect(s.region(4).textContent).toBe("");
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("still says Lost the server when a resync leaves the page catching up", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.advance(ALERT_WINDOW_MS / 2);
    s.connect("catching-up");
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(LOST_PARTS)]);
  });

  it("still says an Emergency that was taken back before its alert", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(ALERT_WINDOW_MS / 2);
    s.apply(precedenceTo("ci-a", "W1AW", "routine"));
    expect(s.store.getState().session.roster.find((e) => e.checkInId === "ci-a")?.precedence).toBe("routine");
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("still says an Emergency for a station removed before its alert", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(ALERT_WINDOW_MS / 2);
    s.apply(event("checkin.removed", { checkInId: "ci-a" }));
    expect(s.store.getState().session.roster.some((e) => e.checkInId === "ci-a")).toBe(false);
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("batches two stations and Lost the server inside one window into one write", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.apply(precedenceTo("ci-c", "N3XYZ", "emergency"));
    s.connect("catching-up");
    s.connect("out-of-sync");
    expect(s.writes(4, SETTLE_MS)).toEqual([
      alertText({ emergencies: { names: ["W1AW", "N3XYZ"], more: 0 }, lostServer: true }),
    ]);
  });

  it("holds a second alert until the hold has passed, then writes it", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(ALERT_WINDOW_MS);
    s.advance(100);
    s.apply(precedenceTo("ci-c", "N3XYZ", "emergency"));
    // The first alert fired at ALERT_WINDOW_MS; 100 ms later the second arrived.
    s.advance(ALERT_HOLD_MS - 100 - STEP_MS);
    expect(s.region(4).textContent).toBe(alertText(emergencyParts("W1AW")));
    s.advance(STEP_MS + CLEAR_THEN_WRITE_MS);
    expect(s.region(4).textContent).toBe(alertText(emergencyParts("N3XYZ")));
  });
});

describe("useSessionAlerts — what never reaches it", () => {
  const silent = (s: ReturnType<typeof setup>): void => {
    s.advance(SETTLE_MS);
    expect(s.region(4).textContent).toBe("");
  };

  it("a routine check-in", () => {
    const s = setup();
    s.apply(event("checkin.added", { checkInId: "ci-n", callsign: "N9NEW" }));
    silent(s);
  });

  it("a check-in whose add frame claims Emergency", () => {
    const s = setup();
    s.apply(event("checkin.added", { checkInId: "ci-n", callsign: "N9NEW", precedence: "emergency" }));
    silent(s);
  });

  it("a change to Emergency for a station the roster does not hold", () => {
    const s = setup();
    s.apply(precedenceTo("ci-zz", "Z9ZZZ", "emergency"));
    silent(s);
  });

  it("a change to Priority", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "priority"));
    silent(s);
  });

  it("a change from Emergency to Routine", () => {
    const s = setup();
    s.apply(precedenceTo("ci-e", "K3EMG", "routine"));
    silent(s);
  });

  it("an edit of an Emergency station that leaves it Emergency", () => {
    const s = setup();
    s.apply(precedenceTo("ci-e", "K3EMG", "emergency", OTHER, { name: "Pat" }));
    s.apply(precedenceTo("ci-e", "K3EMG", "emergency", OTHER, { signalReport: "59" }));
    s.apply(precedenceTo("ci-e", "K3EMG", "emergency", OTHER, { notes: "Needs a relay" }));
    silent(s);
  });

  it("a change to Emergency that arrives in a catch-up batch", () => {
    const s = setup();
    act(() => s.store.getState().applyCatchUp([precedenceTo("ci-a", "W1AW", "emergency")]));
    expect(s.store.getState().session.roster.find((e) => e.checkInId === "ci-a")?.precedence).toBe("emergency");
    silent(s);
  });

  it("an Emergency that arrives in a snapshot, reset or seeded", () => {
    const s = setup();
    const flagged = summary({
      latestSeq: 50,
      roster: [row("ci-a", "W1AW", { precedence: "emergency" }), row("ci-b", "K2ABC")],
    });
    act(() => s.store.getState().resetFromSnapshot(flagged));
    const flaggedAgain = summary({
      latestSeq: 60,
      roster: [row("ci-a", "W1AW"), row("ci-b", "K2ABC", { precedence: "emergency" })],
    });
    act(() => s.store.getState().seedFromSnapshot(flaggedAgain));
    expect(s.store.getState().session.roster.find((e) => e.checkInId === "ci-b")?.precedence).toBe("emergency");
    silent(s);
  });

  it("the move to catching-up", () => {
    const s = setup();
    s.connect("catching-up");
    silent(s);
  });

  it("a lock frame and a next frame", () => {
    const s = setup();
    act(() =>
      s.store.getState().applyLock({ checkInId: "ci-e", holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" }),
    );
    act(() => s.store.getState().applyNext({ type: "next", seq: 9, next: "ci-e", roundComplete: false } as never));
    silent(s);
  });
});

describe("useSessionAlerts — an Emergency the store learned before its frame", () => {
  /** A control reply: the session as the server holds it after `latestSeq`. */
  const reply = (latestSeq: number, flagged: Record<string, string>) =>
    summary({
      latestSeq,
      roster: [
        row("ci-a", "W1AW", { precedence: flagged["ci-a"] ?? "routine" }),
        row("ci-b", "K2ABC", { precedence: flagged["ci-b"] ?? "routine" }),
        row("ci-c", "N3XYZ", { precedence: flagged["ci-c"] ?? "routine" }),
        row("ci-e", "K3EMG", { precedence: "emergency" }),
      ],
    });
  /** A frame with a chosen `seq`, as one the reply has outrun carries. */
  const frameAt = (at: number, e: WireEvent): WireEvent => ({ ...e, seq: at }) as WireEvent;

  it("alerts another operator's change whose frame arrives after a control reply already holds it", () => {
    const s = setup();
    // This console's own reply (seq 6) outruns the other operator's frame (seq 5).
    act(() => {
      s.store.getState().seedFromSnapshot(reply(6, { "ci-a": "emergency" }));
    });
    expect(s.store.getState().session.roster.find((e) => e.checkInId === "ci-a")?.precedence).toBe("emergency");
    s.apply(frameAt(5, precedenceTo("ci-a", "W1AW", "emergency")));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("alerts it once, however many later edits leave the station Emergency", () => {
    const s = setup();
    act(() => {
      s.store.getState().seedFromSnapshot(reply(6, { "ci-a": "emergency" }));
    });
    s.apply(frameAt(5, precedenceTo("ci-a", "W1AW", "emergency")));
    s.advance(SETTLE_MS);
    s.apply(frameAt(7, precedenceTo("ci-a", "W1AW", "emergency", OTHER, { name: "Pat" })));
    s.apply(frameAt(8, precedenceTo("ci-a", "W1AW", "emergency", OTHER, { notes: "Needs a relay" })));
    expect(s.writes(4, SETTLE_MS * 2)).toEqual([]);
  });

  it("stays silent for this console's own change whose reply came first, and for later edits of it", () => {
    const s = setup();
    act(() => {
      s.store.getState().seedFromSnapshot(reply(6, { "ci-a": "emergency" }));
    });
    s.apply(frameAt(5, precedenceTo("ci-a", "W1AW", "emergency", ME)));
    s.apply(frameAt(7, precedenceTo("ci-a", "W1AW", "emergency", OTHER, { name: "Pat" })));
    s.advance(SETTLE_MS * 2);
    expect(s.region(4).textContent).toBe("");
  });

  it("stays silent for an edit of a station already Emergency when the page loaded", () => {
    const s = setup();
    act(() => {
      s.store.getState().seedFromSnapshot(reply(6, {}));
    });
    s.apply(frameAt(7, precedenceTo("ci-e", "K3EMG", "emergency", OTHER, { name: "Pat" })));
    s.advance(SETTLE_MS * 2);
    expect(s.region(4).textContent).toBe("");
  });

  it("stays silent for an edit of a station that became Emergency in a catch-up", () => {
    const s = setup();
    s.connect("catching-up");
    act(() => {
      s.store.getState().applyCatchUp([frameAt(5, precedenceTo("ci-a", "W1AW", "emergency"))]);
    });
    s.connect("live");
    s.apply(frameAt(6, precedenceTo("ci-a", "W1AW", "emergency", OTHER, { name: "Pat" })));
    s.advance(SETTLE_MS * 2);
    expect(s.region(4).textContent).toBe("");
  });

  it("stays silent for an edit of a station that became Emergency in a fresh snapshot", () => {
    const s = setup();
    s.connect("catching-up");
    act(() => {
      s.store.getState().resetFromSnapshot(reply(50, { "ci-c": "emergency" }));
    });
    s.connect("live");
    s.apply(frameAt(51, precedenceTo("ci-c", "N3XYZ", "emergency", OTHER, { name: "Pat" })));
    s.advance(SETTLE_MS * 2);
    expect(s.region(4).textContent).toBe("");
  });

  it("stays silent for an edit of a station Emergency in the first snapshot, which lands after the mount", () => {
    const s = setup({ unseeded: true, firstLoad: true });
    act(() => {
      s.store.getState().resetFromSnapshot(summary({ latestSeq: 1 }));
    });
    s.connect("live");
    s.apply(precedenceTo("ci-e", "K3EMG", "emergency", OTHER, { name: "Pat" }));
    s.advance(SETTLE_MS * 2);
    expect(s.region(4).textContent).toBe("");
    // The hook is listening: a real change is said.
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("stays silent, once a viewer may hear Emergencies, for an edit of a station flagged before they could", () => {
    const s = setup({ role: "participant" });
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(SETTLE_MS);
    expect(s.region(4).textContent).toBe("");
    // A hand-off raises the viewer's role while the page stays mounted.
    s.view.rerender(<Harness store={s.store} accountId={ME} viewerRole="logger" />);
    s.apply(precedenceTo("ci-a", "W1AW", "emergency", OTHER, { name: "Pat" }));
    s.advance(SETTLE_MS * 2);
    expect(s.region(4).textContent).toBe("");
    s.apply(precedenceTo("ci-c", "N3XYZ", "emergency"));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("N3XYZ"))]);
  });

  it("stays silent for an edit of an Emergency station after a frame of another kind named it", () => {
    const s = setup();
    // A callbook answer for the station: server-minted, with no precedence and no actor.
    s.apply(event("checkin.enriched", { checkInId: "ci-e", name: "Pat" }, null));
    s.apply(precedenceTo("ci-e", "K3EMG", "emergency", OTHER, { notes: "Needs a relay" }));
    s.advance(SETTLE_MS * 2);
    expect(s.region(4).textContent).toBe("");
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("alerts a station taken back in a catch-up and flagged again live", () => {
    const s = setup();
    s.connect("catching-up");
    act(() => {
      s.store.getState().applyCatchUp([frameAt(5, precedenceTo("ci-e", "K3EMG", "routine"))]);
    });
    s.connect("live");
    s.advance(SETTLE_MS);
    s.apply(frameAt(6, precedenceTo("ci-e", "K3EMG", "emergency")));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("K3EMG"))]);
  });
});

describe("useSessionAlerts — not governed, not paused", () => {
  it("alerts with Roster announcements off", () => {
    const { result } = renderHook(() => useRosterAnnouncements());
    act(() => result.current[1]("off"));
    expect(result.current[0]).toBe("off");
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });
});

describe("useSessionAlerts — whose Emergency", () => {
  it("never alerts this console's own change to Emergency", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency", ME));
    s.advance(SETTLE_MS);
    expect(s.region(4).textContent).toBe("");
  });

  it("alerts an actor-stamped change to Emergency while this console's account is unknown", () => {
    const s = setup({ accountId: null });
    s.apply(precedenceTo("ci-a", "W1AW", "emergency", ME));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });
});

describe("useSessionAlerts — who hears it", () => {
  it("a Relay hears the Emergency alert", () => {
    const s = setup({ role: "relay" });
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  it("an NCS hears the Emergency alert", () => {
    const s = setup({ role: "net-control" });
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(emergencyParts("W1AW"))]);
  });

  for (const role of [null, "participant"] as const) {
    it(`a ${role ?? "role-less"} viewer hears no Emergency alert but does hear Lost the server`, () => {
      const s = setup({ role });
      s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
      s.advance(SETTLE_MS);
      expect(s.region(4).textContent).toBe("");
      s.connect("catching-up");
      s.connect("out-of-sync");
      expect(s.writes(4, SETTLE_MS)).toEqual([alertText(LOST_PARTS)]);
    });
  }
});

describe("useSessionAlerts — a repeat is spoken", () => {
  it("writes a station re-flagged after its first alert again, emptied between", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(SETTLE_MS);
    const text = alertText(emergencyParts("W1AW"));
    expect(s.region(4).textContent).toBe(text);
    s.apply(precedenceTo("ci-a", "W1AW", "routine"));
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    expect(s.writes(4, SETTLE_MS)).toEqual([text]);
  });

  it("empties the region before every write, for the clear gap", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(SETTLE_MS);
    s.apply(precedenceTo("ci-c", "N3XYZ", "emergency"));
    // Due one window later (the hold has passed): emptied at once, written a gap later.
    s.advance(ALERT_WINDOW_MS);
    expect(s.region(4).textContent).toBe("");
    s.advance(CLEAR_THEN_WRITE_MS - STEP_MS);
    expect(s.region(4).textContent).toBe("");
    s.advance(STEP_MS);
    expect(s.region(4).textContent).toBe(alertText(emergencyParts("N3XYZ")));
  });

  it("keeps its last message an hour later, never cleared on a timer", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(SETTLE_MS);
    s.jump(60 * 60 * 1_000);
    expect(s.region(4).textContent).toBe(alertText(emergencyParts("W1AW")));
  });
});

describe("useSessionAlerts — Lost the server is spoken once", () => {
  it("is one write for one move into out-of-sync, whatever changes while out-of-sync", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.advance(SETTLE_MS);
    expect(s.region(4).textContent).toBe(alertText(LOST_PARTS));
    s.connect("out-of-sync");
    act(() =>
      s.store.getState().applyLock({ checkInId: "ci-a", holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" }),
    );
    s.apply(event("checkin.added", { checkInId: "ci-n", callsign: "N9NEW" }));
    expect(s.writes(4, SETTLE_MS * 2)).toEqual([]);
  });

  it("is a second write for a second move into out-of-sync after a resync", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.advance(SETTLE_MS);
    s.connect("catching-up");
    s.connect("out-of-sync");
    expect(s.writes(4, SETTLE_MS)).toEqual([alertText(LOST_PARTS)]);
  });
});

describe("useSessionAlerts — channel 3", () => {
  it("speaks catching up on a move from live, and live again on the return", () => {
    const s = setup();
    s.connect("catching-up");
    expect(s.writes(3, CLEAR_THEN_WRITE_MS * 2)).toEqual([connectionText("catching-up")]);
    s.connect("live");
    expect(s.writes(3, CLEAR_THEN_WRITE_MS * 2)).toEqual([connectionText("live-again")]);
  });

  it("is a polite region, and the alert an assertive one", () => {
    const s = setup();
    expect(s.region(3)).toHaveAttribute("role", "status");
    expect(s.region(4)).toHaveAttribute("role", "alert");
  });

  it("says nothing on a move from out-of-sync to catching-up", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    s.advance(SETTLE_MS);
    s.connect("catching-up");
    expect(s.writes(3, SETTLE_MS)).toEqual([]);
    // Nor does it empty the region: it keeps its last message.
    expect(s.region(3).textContent).toBe(connectionText("catching-up"));
  });

  it("says nothing on the first load's move to live", () => {
    const s = setup({ firstLoad: true });
    s.connect("live");
    s.advance(SETTLE_MS);
    expect(s.region(3).textContent).toBe("");
    expect(s.region(4).textContent).toBe("");
  });

  it("never carries the move to out-of-sync, which is channel 4's", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("out-of-sync");
    expect(s.writes(3, SETTLE_MS)).toEqual([connectionText("catching-up")]);
    expect(s.region(4).textContent).toBe(alertText(LOST_PARTS));
    // A move channel 3 does not speak leaves its last message in place.
    expect(s.region(3).textContent).toBe(connectionText("catching-up"));
  });

  it("says live again after a first load that was lost and then recovered", () => {
    const s = setup({ firstLoad: true });
    s.connect("out-of-sync");
    s.advance(SETTLE_MS);
    expect(s.region(4).textContent).toBe(alertText(LOST_PARTS));
    expect(s.region(3).textContent).toBe("");
    s.connect("catching-up");
    s.connect("live");
    expect(s.writes(3, SETTLE_MS)).toEqual([connectionText("live-again")]);
  });

  it("does not say live again for a first load lost and recovered before Lost the server was said", () => {
    const s = setup({ firstLoad: true });
    s.connect("out-of-sync");
    s.advance(ALERT_WINDOW_MS / 2);
    s.connect("catching-up");
    s.connect("live");
    expect(s.writes(3, SETTLE_MS * 2)).toEqual([]);
    expect(s.writes(4, SETTLE_MS)).toEqual([]);
    expect(s.region(3).textContent).toBe("");
    expect(s.region(4).textContent).toBe("");
  });

  it("says live again after a spoken catching up, though Lost the server was withdrawn", () => {
    const s = setup();
    s.connect("catching-up");
    s.advance(CLEAR_THEN_WRITE_MS * 2);
    expect(s.region(3).textContent).toBe(connectionText("catching-up"));
    s.connect("out-of-sync");
    s.advance(ALERT_WINDOW_MS / 2);
    s.connect("catching-up");
    s.connect("live");
    expect(s.writes(3, SETTLE_MS)).toEqual([connectionText("live-again")]);
    expect(s.region(4).textContent).toBe("");
  });

  it("says live again once, not on every later frame", () => {
    const s = setup();
    s.connect("catching-up");
    s.connect("live");
    s.advance(SETTLE_MS);
    s.connect("live");
    s.apply(event("checkin.added", { checkInId: "ci-n", callsign: "N9NEW" }));
    expect(s.writes(3, SETTLE_MS)).toEqual([]);
  });
});

describe("useSessionAlerts — the region's writes", () => {
  it("lets a newer line inside the clear gap replace the pending write", () => {
    const s = setup();
    s.connect("catching-up");
    // Inside the first line's clear gap, so its write is still pending.
    s.advance(STEP_MS);
    s.connect("live");
    expect(s.writes(3, SETTLE_MS)).toEqual([connectionText("live-again")]);
  });

  it("leaves no timer running once unmounted mid-alert", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.advance(ALERT_WINDOW_MS);
    expect(vi.getTimerCount()).toBeGreaterThan(0);
    s.view.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("hears nothing once unmounted: no later frame or lost server starts a timer", () => {
    const s = setup();
    s.view.unmount();
    s.store.getState().applyEvent(precedenceTo("ci-a", "W1AW", "emergency"));
    expect(vi.getTimerCount()).toBe(0);
    s.store.getState().setConnection("catching-up");
    s.store.getState().setConnection("out-of-sync");
    expect(vi.getTimerCount()).toBe(0);
  });

  it("leaves no timer running once unmounted with an alert pending", () => {
    const s = setup();
    s.apply(precedenceTo("ci-a", "W1AW", "emergency"));
    s.view.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });
});

