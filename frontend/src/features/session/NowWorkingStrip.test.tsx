// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactElement } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Mock } from "vitest";
import type { StoreApi } from "zustand/vanilla";

import { ProblemError } from "../auth/authApi";
import { messageForProblem } from "../../errors/problemMessages";
import { useDecisionStatus } from "./decisionStatus";
import type { DecisionStatus } from "./decisionStatus";
import { NowWorkingStrip } from "./NowWorkingStrip";
import type { StripApi } from "./NowWorkingStrip";
import { createSessionStore } from "./sessionStore";
import type { SessionStore } from "./sessionStore";
import type { SessionSummaryBody, ViewerRole, WireEvent } from "./sessionWire";
import { useRollCall } from "./useRollCall";
import type { RollCall, RollCallApi, ScheduleTimeout } from "./useRollCall";
import { expectNoAxeViolations } from "../../test/axe";
import { failureStands } from "../../test/decisionStatusProbe";
import { routedFetch } from "../../test/hangingFetch";
import type { RouteAnswer } from "../../test/hangingFetch";
import { REQUEST_TIMEOUT_MS } from "../../api/client";
import { claimControl, closeSession, getSession, updateCheckIn } from "./sessionApi";
import { DEFAULT_ROLL_CALL_API } from "./useRollCall";
import { jsonResponse } from "../../test/fetchStubs";

const A = "ci-a";
const B = "ci-b";
const C = "ci-c";
const AT = "2026-07-16T00:05:00Z";

function row(checkInId: string, callsign: string, extra: Record<string, unknown> = {}) {
  return {
    checkInId,
    callsign,
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: "acct",
    source: "staff",
    staying: "in-and-out",
    precedence: "routine",
    worked: false,
    outcome: "none",
    attempts: 0,
    outcomeHistory: [],
    version: 2,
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
    latestSeq: 5,
    participantCount: 3,
    viewerRole: "net-control",
    workingCheckInId: A,
    netNote: null,
    controlState: "active",
    activeNcsAccountId: "acct",
    round: 1,
    rollSeq: 5,
    orderSeq: 3,
    arranged: false,
    next: B,
    roundComplete: false,
    roster: [
      row(A, "K1ABC", { name: "Hiram", location: "Newington" }),
      row(B, "W1AW"),
      row(C, "N1CCK"),
    ],
    definition: { title: "Net", connections: [], netCategory: "traffic", netType: "open" },
    ...overrides,
  } as unknown as SessionSummaryBody;
}

interface Deferred {
  readonly resolve: (value: SessionSummaryBody) => void;
  readonly reject: (error: unknown) => void;
}

/** A fake call whose every invocation waits until the test answers it. */
function pendingCall(): { fn: Mock; answers: Deferred[] } {
  const answers: Deferred[] = [];
  const fn = vi.fn(
    () =>
      new Promise<SessionSummaryBody>((resolve, reject) => {
        answers.push({ resolve, reject });
      }),
  );
  return { fn, answers };
}

function problem(type: string, status = 409): ProblemError {
  return new ProblemError({ type, status });
}

interface Setup {
  readonly store: StoreApi<SessionStore>;
  readonly advance: ReturnType<typeof pendingCall>;
  readonly back: ReturnType<typeof pendingCall>;
  readonly startRound: ReturnType<typeof pendingCall>;
  readonly setWorked: ReturnType<typeof pendingCall>;
  readonly getSession: Mock;
  readonly stripApi: { updateCheckIn: Mock; closeSession: Mock; claimControl: Mock; getSession: Mock };
  readonly timers: (() => void)[];
  readonly clock: { now: number };
  readonly rollCall: { current: RollCall | null };
  readonly status: { current: DecisionStatus | null };
  readonly user: ReturnType<typeof userEvent.setup>;
  readonly unmount: () => void;
}

function Harness({
  store,
  api,
  stripApi,
  scheduleTimeout,
  now,
  editing,
  onRollCall,
  onStatus,
}: {
  readonly store: StoreApi<SessionStore>;
  readonly api: RollCallApi;
  readonly stripApi: StripApi;
  readonly scheduleTimeout: ScheduleTimeout;
  readonly now: () => number;
  readonly editing: string | null;
  readonly onRollCall: (rollCall: RollCall) => void;
  readonly onStatus: (status: DecisionStatus) => void;
}): ReactElement {
  const status = useDecisionStatus();
  const rollCall = useRollCall({ sessionId: "s1", store, status, api, scheduleTimeout });
  onRollCall(rollCall);
  onStatus(status);
  return (
    <>
      <input aria-label="elsewhere" data-elsewhere />
      <NowWorkingStrip
        sessionId="s1"
        store={store}
        rollCall={rollCall}
        decisionStatus={status}
        api={stripApi}
        now={now}
        editingCheckInId={editing}
      />
      <button type="button" data-after>
        after
      </button>
    </>
  );
}

function setup(
  options: {
    readonly snapshot?: Record<string, unknown>;
    readonly role?: ViewerRole;
    readonly transport?: "live" | "catching-up" | "out-of-sync";
    /** The station this console holds open in the detail modal. */
    readonly editing?: string;
  } = {},
): Setup {
  const store = createSessionStore();
  store.getState().seedFromSnapshot(summary({ viewerRole: options.role ?? "net-control", ...options.snapshot }));
  store.getState().setConnection(options.transport ?? "live");
  const advance = pendingCall();
  const back = pendingCall();
  const startRound = pendingCall();
  const setWorked = pendingCall();
  const getSession = vi.fn();
  const stripApi = {
    updateCheckIn: vi.fn().mockResolvedValue(summary()),
    closeSession: vi.fn().mockResolvedValue(summary({ lifecycle: "closed" })),
    claimControl: vi.fn().mockResolvedValue(summary({ controlState: "active" })),
    getSession: vi.fn().mockResolvedValue(null),
  };
  const timers: (() => void)[] = [];
  const scheduleTimeout: ScheduleTimeout = (fn) => {
    timers.push(fn);
    return () => {
      const index = timers.indexOf(fn);
      if (index !== -1) {
        timers.splice(index, 1);
      }
    };
  };
  const clock = { now: 10_000 };
  const rollCall: { current: RollCall | null } = { current: null };
  const status: { current: DecisionStatus | null } = { current: null };
  const user = userEvent.setup();
  const view = render(
    <Harness
      store={store}
      api={{
        advance: advance.fn,
        back: back.fn,
        startRound: startRound.fn,
        setWorkedStation: setWorked.fn,
        getSession,
      }}
      stripApi={stripApi as unknown as StripApi}
      scheduleTimeout={scheduleTimeout}
      now={() => clock.now}
      editing={options.editing ?? null}
      onRollCall={(current) => {
        rollCall.current = current;
      }}
      onStatus={(current) => {
        status.current = current;
      }}
    />,
  );
  return {
    store,
    advance,
    back,
    startRound,
    setWorked,
    getSession,
    stripApi,
    timers,
    clock,
    rollCall,
    status,
    user,
    unmount: view.unmount,
  };
}

function strip(): HTMLElement {
  const found = document.querySelector<HTMLElement>("[data-now-working-strip]");
  if (found === null) {
    throw new Error("no strip");
  }
  return found;
}

function item(name: string): HTMLElement {
  const found = strip().querySelector<HTMLElement>(`[data-strip-item="${name}"]`);
  if (found === null) {
    throw new Error(`no strip item ${name}`);
  }
  return found;
}

function itemNames(): (string | null)[] {
  const toolbar = within(strip()).getByRole("toolbar");
  return [...toolbar.querySelectorAll("[data-strip-item]")].map((el) => el.getAttribute("data-strip-item"));
}

function statusRegion(): HTMLElement {
  const found = strip().querySelector<HTMLElement>("[data-decision-status]");
  if (found === null) {
    throw new Error("no decision status");
  }
  return found;
}

function event(seq: number, kind: WireEvent["kind"], payload: Record<string, unknown>): WireEvent {
  return { seq, at: AT, kind, payload } as unknown as WireEvent;
}

/** Folds an advance's events the way the server orders them, then its `next` frame. */
function foldAdvance(
  store: StoreApi<SessionStore>,
  step: {
    readonly seq: number;
    readonly from: string | null;
    readonly outcome?: "worked" | "no-answer";
    readonly attempts?: number;
    readonly to: string | null;
    readonly next: string | null;
    readonly roundComplete?: boolean;
    readonly withNext?: boolean;
  },
): number {
  let seq = step.seq;
  act(() => {
    if (step.from !== null) {
      store.getState().applyEvent(
        event(seq, "station.outcome-set", {
          checkInId: step.from,
          outcome: step.outcome ?? "worked",
          attempts: step.attempts ?? 0,
        }),
      );
      seq += 1;
    }
    store.getState().applyEvent(event(seq, "cursor.moved", { checkInId: step.to }));
    if (step.withNext !== false) {
      store.getState().applyNext({
        type: "next",
        seq,
        next: step.next,
        roundComplete: step.roundComplete ?? false,
      });
    }
  });
  return seq;
}

function foldNext(store: StoreApi<SessionStore>, seq: number, next: string | null, roundComplete = false): void {
  act(() => {
    store.getState().applyNext({ type: "next", seq, next, roundComplete });
  });
}

async function answer(deferred: Deferred | undefined, body: SessionSummaryBody): Promise<void> {
  await act(async () => {
    deferred?.resolve(body);
    await Promise.resolve();
  });
}

async function fail(deferred: Deferred | undefined, error: unknown): Promise<void> {
  await act(async () => {
    deferred?.reject(error);
    await Promise.resolve();
  });
}

/** Heard on A, answered and folded: the stack holds {from A, to B}, token 7. */
async function landHeard(s: Setup): Promise<void> {
  item("heard").focus();
  await s.user.keyboard("{Enter}");
  await answer(s.advance.answers.at(-1), summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
  foldAdvance(s.store, { seq: 6, from: A, to: B, next: C });
}

describe("NowWorkingStrip — states", () => {
  it("holds the working station, out of a toolbar in the decision order, one tab stop", () => {
    setup();
    expect(strip().getAttribute("data-strip-state")).toBe("working");
    expect(strip().getAttribute("data-working-key")).toBe(A);
    expect(itemNames()).toEqual([
      "report",
      "staying",
      "heard",
      "no-answer",
      "traffic",
      "precedence",
      "back",
    ]);
    const stops = [...within(strip()).getByRole("toolbar").querySelectorAll("button")].filter(
      (button) => button.tabIndex === 0,
    );
    expect(stops).toEqual([item("heard")]);
    expect(item("heard")).toHaveAttribute("aria-keyshortcuts", "Enter");
    expect(item("no-answer")).toHaveAttribute("aria-keyshortcuts", "x");
    expect(item("traffic")).toHaveAttribute("aria-keyshortcuts", "t");
    expect(item("precedence")).toHaveAttribute("aria-keyshortcuts", "p");
    expect(item("back")).toHaveAttribute("aria-keyshortcuts", "Backspace");
    for (const keycap of strip().querySelectorAll("kbd")) {
      expect(keycap).toHaveAttribute("aria-hidden", "true");
    }
  });

  it("is a section labelled by its hidden heading, with the preview naming the server's next", () => {
    setup();
    const section = strip();
    expect(section.tagName).toBe("SECTION");
    const heading = document.getElementById(section.getAttribute("aria-labelledby") ?? "");
    expect(heading?.tagName).toBe("H2");
    expect(section.querySelector("[data-next-preview]")?.getAttribute("data-next-key")).toBe(B);
  });

  it("hides the preview while next still names the working station", () => {
    setup({ snapshot: { next: A } });
    expect(strip().querySelector("[data-next-preview]")).toBeNull();
  });

  it("offers Start with the server's next while nothing is working", () => {
    setup({ snapshot: { workingCheckInId: null, next: C } });
    expect(strip().getAttribute("data-strip-state")).toBe("nothing-working");
    expect(itemNames()).toEqual(["start-with", "back"]);
    expect(item("start-with").tabIndex).toBe(0);
  });

  it("waits for check-ins on an empty roster, with Back still offered", () => {
    setup({ snapshot: { workingCheckInId: null, next: null, roster: [] } });
    expect(strip().getAttribute("data-strip-state")).toBe("waiting");
    expect(itemNames()).toEqual(["back"]);
    expect(item("back")).toHaveAttribute("aria-disabled", "true");
  });

  it("offers Start round N+1 and Close net once the round is complete", () => {
    setup({ snapshot: { workingCheckInId: null, next: null, roundComplete: true, round: 3 } });
    expect(strip().getAttribute("data-strip-state")).toBe("round-complete");
    expect(strip().getAttribute("data-round")).toBe("3");
    expect(itemNames()).toEqual(["start-round", "close-net", "back"]);
    expect(item("start-round").tabIndex).toBe(0);
  });

  it("returns to nothing working and says why when the working station leaves the roster", async () => {
    const s = setup();
    act(() => {
      s.store.getState().applyEvent(event(6, "checkin.removed", { checkInId: A }));
    });
    expect(strip().getAttribute("data-strip-state")).toBe("nothing-working");
    await waitFor(() => expect(statusRegion().textContent).not.toBe(""));
  });

  it("also says why when the working station is blocked", async () => {
    const s = setup();
    act(() => {
      s.store.getState().applyEvent(event(6, "station.blocked", { accountId: "acct-x" }));
      s.store.getState().applyEvent(event(7, "checkin.removed", { checkInId: A }));
    });
    expect(strip().getAttribute("data-strip-state")).toBe("nothing-working");
    await waitFor(() => expect(statusRegion().textContent).not.toBe(""));
  });

  it("disables the choosers while another operator holds the working station's lock", async () => {
    const s = setup();
    act(() => {
      s.store.getState().applyLock({ checkInId: A, holderCallsign: "KC1ABC", expiresAt: "2099-01-01T00:00:00Z" });
    });
    expect(strip().querySelector("[data-strip-editing]")).not.toBeNull();
    for (const name of ["report", "staying", "traffic", "precedence"]) {
      expect(item(name)).toHaveAttribute("aria-disabled", "true");
    }
    expect(item("heard")).not.toHaveAttribute("aria-disabled");
    await s.user.click(item("traffic"));
    expect(within(strip()).queryByRole("spinbutton")).toBeNull();
    expect(s.stripApi.updateCheckIn).not.toHaveBeenCalled();
    expect(statusRegion().textContent).not.toBe("");
  });

  it.each(["catching-up", "out-of-sync"] as const)("disables every item while %s", async (transport) => {
    const s = setup({ transport });
    expect(strip().getAttribute("data-transport")).toBe(transport);
    for (const name of itemNames()) {
      expect(item(name ?? "")).toHaveAttribute("aria-disabled", "true");
    }
    item("heard").focus();
    await s.user.keyboard("{Enter}x");
    expect(s.advance.fn).not.toHaveBeenCalled();
  });

  it("offers Take control as the paused toolbar's one item, to the roles that can claim", () => {
    for (const role of ["owner", "net-control", "logger"] as const) {
      const s = setup({ role, snapshot: { controlState: "stalled" } });
      expect(strip().getAttribute("data-strip-state")).toBe("paused");
      expect(itemNames()).toEqual(["take-control"]);
      expect(item("take-control").tabIndex).toBe(0);
      s.unmount();
    }
  });

  it("gives a Relay no toolbar while the net is paused", () => {
    setup({ role: "relay", snapshot: { controlState: "stalled" } });
    expect(within(strip()).queryByRole("toolbar")).toBeNull();
  });

  it("takes control from the paused toolbar, seeding the summary and confirming on channel 1", async () => {
    const s = setup({ snapshot: { controlState: "stalled" } });
    item("take-control").focus();
    await s.user.keyboard("{Enter}");

    expect(s.stripApi.claimControl).toHaveBeenCalledWith("s1");
    await waitFor(() => expect(s.store.getState().session.controlState).toBe("active"));
    expect(statusRegion().textContent).not.toBe("");
  });

  it("sends one claim however many times Take control is pressed before it settles", async () => {
    const s = setup({ snapshot: { controlState: "stalled" } });
    s.stripApi.claimControl.mockReturnValue(new Promise(() => {}));
    item("take-control").focus();
    await s.user.keyboard("{Enter}{Enter}");
    expect(s.stripApi.claimControl).toHaveBeenCalledTimes(1);
  });

  it("reports a refused claim on channel 1 and stays paused", async () => {
    const s = setup({ snapshot: { controlState: "stalled" } });
    s.stripApi.claimControl.mockRejectedValue(new ProblemError({ type: "/errors/control-not-stalled", status: 409 }));
    item("take-control").focus();
    await s.user.keyboard("{Enter}");

    await waitFor(() =>
      expect(statusRegion().textContent).toBe(messageForProblem({ type: "/errors/control-not-stalled", status: 409 })),
    );
    expect(s.store.getState().session.controlState).toBe("stalled");
  });

  it("lands focus on Take control when the net stalls under focus in the toolbar", () => {
    const s = setup();
    item("no-answer").focus();
    act(() => {
      s.store.getState().applyEvent(event(6, "ncs.stalled", {}));
    });
    expect(document.activeElement).toBe(item("take-control"));
  });

  it("gives a Logger the choosers only, the roving start on the first", () => {
    setup({ role: "logger" });
    expect(itemNames()).toEqual(["report", "staying", "traffic", "precedence"]);
    expect(item("report").tabIndex).toBe(0);
  });

  it("gives a Relay no toolbar at all", () => {
    setup({ role: "relay" });
    expect(within(strip()).queryByRole("toolbar")).toBeNull();
  });

  it("gives an Owner the NCS toolbar", () => {
    setup({ role: "owner" });
    expect(itemNames()).toContain("heard");
  });

  it("renders the one decision status, present at mount", () => {
    setup();
    expect(strip().querySelectorAll("[role='status'][data-decision-status]")).toHaveLength(1);
  });

  it("has no WCAG 2.1 AA violations while working, and with a chooser open", async () => {
    const s = setup();
    await expectNoAxeViolations(strip());
    await s.user.click(item("precedence"));
    await expectNoAxeViolations(strip());
  });
});

describe("NowWorkingStrip — Heard, No answer, Start with", () => {
  it("sends Heard from the working station to the server's next with the folded roll seq", async () => {
    // `next` names the LATER row, so a client rule picking the first waiting row would send B.
    const s = setup({ snapshot: { next: C } });
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledTimes(1);
    expect(s.advance.fn).toHaveBeenCalledWith("s1", {
      outcome: "worked",
      from: A,
      to: C,
      expectedRollSeq: 5,
    });
  });

  it("sends No answer on x", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("x");
    expect(s.advance.fn).toHaveBeenCalledWith("s1", {
      outcome: "no-answer",
      from: A,
      to: B,
      expectedRollSeq: 5,
    });
  });

  it("sends Start with as a worked advance with no from", async () => {
    const s = setup({ snapshot: { workingCheckInId: null, next: C } });
    item("start-with").focus();
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledWith("s1", {
      outcome: "worked",
      from: null,
      to: C,
      expectedRollSeq: 5,
    });
  });

  it("changes nothing locally until the events fold, and seeds no summary", async () => {
    const s = setup();
    act(() => {
      s.store.getState().addPending("ce-1", "KB1VTR");
    });
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    expect(s.store.getState().session.workingCheckInId).toBe(A);
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    // Still the state the decision was made from: the receipt is not seeded.
    expect(s.store.getState().session.workingCheckInId).toBe(A);
    expect(strip().getAttribute("data-working-key")).toBe(A);
    expect(s.store.getState().pending.has("ce-1")).toBe(true);
    foldAdvance(s.store, { seq: 6, from: A, to: B, next: C });
    expect(strip().getAttribute("data-working-key")).toBe(B);
    expect(s.store.getState().pending.has("ce-1")).toBe(true);
  });

  it("confirms on channel 1 once the events have folded", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    expect(statusRegion().textContent).toBe("");
    foldAdvance(s.store, { seq: 6, from: A, to: B, next: C });
    expect(statusRegion().textContent).not.toBe("");
  });

  it("keeps focus on the toolbar and resets the roving item to Heard after a decision", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{ArrowRight}");
    expect(document.activeElement).toBe(item("no-answer"));
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    foldAdvance(s.store, { seq: 6, from: A, outcome: "no-answer", attempts: 1, to: B, next: C });
    expect(document.activeElement).toBe(item("heard"));
    expect(item("heard").tabIndex).toBe(0);
    expect(item("no-answer").tabIndex).toBe(-1);
  });

  it("moves between items with the arrows, Home and End", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{End}");
    expect(document.activeElement).toBe(item("back"));
    await s.user.keyboard("{Home}");
    expect(document.activeElement).toBe(item("report"));
    await s.user.keyboard("{ArrowLeft}");
    expect(document.activeElement).toBe(item("back"));
    await s.user.keyboard("{ArrowRight}");
    expect(document.activeElement).toBe(item("report"));
  });

  it("never moves focus out of the toolbar when the focused item leaves on a re-render", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{ArrowRight}{ArrowRight}");
    expect(document.activeElement).toBe(item("traffic"));
    // The round's last station is heard by another console: the choosers go.
    foldAdvance(s.store, { seq: 6, from: A, to: null, next: null, roundComplete: true });
    expect(strip().getAttribute("data-strip-state")).toBe("round-complete");
    expect(within(strip()).getByRole("toolbar").contains(document.activeElement)).toBe(true);
  });
});

describe("NowWorkingStrip — the in-flight rule (uncommon paths)", () => {
  it("1a: ignores Enter after the response until the events fold, then sends", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledTimes(1);
    foldAdvance(s.store, { seq: 6, from: A, to: B, next: C });
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledTimes(2);
    expect(s.advance.fn).toHaveBeenLastCalledWith("s1", {
      outcome: "worked",
      from: B,
      to: C,
      expectedRollSeq: 7,
    });
  });

  it("1b: lands at once when the events fold before the response", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    foldAdvance(s.store, { seq: 6, from: A, to: B, next: C });
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledTimes(1);
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledTimes(2);
  });

  it("2: ignores Enter while the events have folded but the commit's next frame has not", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    foldAdvance(s.store, { seq: 6, from: A, to: B, next: C, withNext: false });
    // Enter alone is also stopped by `next` still naming the working station
    // (a `from == to` 400); Backspace is stopped only by the in-flight rule.
    await s.user.keyboard("{Enter}{Backspace}");
    expect(s.advance.fn).toHaveBeenCalledTimes(1);
    expect(s.back.fn).not.toHaveBeenCalled();
    foldNext(s.store, 7, C);
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledTimes(2);
    expect(s.advance.fn).toHaveBeenLastCalledWith("s1", expect.objectContaining({ from: B, to: C }));
  });

  it("3: a second Enter, an x and a Backspace while a decision is in flight send nothing", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await s.user.keyboard("{Enter}x{Backspace}");
    expect(s.advance.fn).toHaveBeenCalledTimes(1);
    expect(s.back.fn).not.toHaveBeenCalled();
  });

  it("4: the 8 s bound refetches and seeds the summary when the fold never catches up", async () => {
    const s = setup();
    s.getSession.mockResolvedValue(
      summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }),
    );
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    expect(s.timers).toHaveLength(1);
    await act(async () => {
      s.timers[0]?.();
      await Promise.resolve();
    });
    expect(s.getSession).toHaveBeenCalledWith("s1");
    await waitFor(() => expect(s.store.getState().session.workingCheckInId).toBe(B));
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledTimes(2);
  });

  it("15: the transport leaving live ends the flight; the catch-up brings the events", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    act(() => s.store.getState().setConnection("catching-up"));
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    act(() => {
      s.store.getState().applyCatchUp([
        event(6, "station.outcome-set", { checkInId: A, outcome: "worked", attempts: 0 }),
        event(7, "cursor.moved", { checkInId: B }),
      ]);
      s.store.getState().applyNext({ type: "next", seq: 7, next: C, roundComplete: false });
      s.store.getState().setConnection("live");
    });
    expect(item("back")).not.toHaveAttribute("aria-disabled");
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledTimes(2);
  });
});

describe("NowWorkingStrip — the undo stack and Back", () => {
  it("has nothing to undo at load: Back is focusable but aria-disabled", async () => {
    const s = setup();
    expect(item("back")).toHaveAttribute("aria-disabled", "true");
    expect(item("back").getAttribute("data-back-to")).toBeNull();
    item("back").focus();
    await s.user.keyboard("{Backspace}{Enter}");
    expect(s.back.fn).not.toHaveBeenCalled();
  });

  it("steps back after a landed Heard with the restore pair and the folded roll seq", async () => {
    const s = setup();
    await landHeard(s);
    expect(item("back")).not.toHaveAttribute("aria-disabled");
    expect(item("back").getAttribute("data-back-to")).toBe(A);
    item("heard").focus();
    await s.user.keyboard("{Backspace}");
    expect(s.back.fn).toHaveBeenCalledWith("s1", {
      to: A,
      restore: { outcome: "none", attempts: 0 },
      expectedRollSeq: 7,
    });
  });

  it("5: steps back twice, each with the right to, restore and roll seq", async () => {
    const s = setup();
    await landHeard(s);
    item("heard").focus();
    await s.user.keyboard("x");
    await answer(s.advance.answers[1], summary({ rollSeq: 9, latestSeq: 9, workingCheckInId: C, next: null }));
    foldAdvance(s.store, { seq: 8, from: B, outcome: "no-answer", attempts: 1, to: C, next: null });

    await s.user.keyboard("{Backspace}");
    expect(s.back.fn).toHaveBeenLastCalledWith("s1", {
      to: B,
      restore: { outcome: "none", attempts: 0 },
      expectedRollSeq: 9,
    });
    await answer(s.back.answers[0], summary({ rollSeq: 11, latestSeq: 11, workingCheckInId: B, next: C }));
    act(() => {
      s.store.getState().applyEvent(event(10, "station.outcome-set", { checkInId: B, outcome: "none", attempts: 0 }));
      s.store.getState().applyEvent(event(11, "cursor.moved", { checkInId: B }));
      s.store.getState().applyNext({ type: "next", seq: 11, next: C, roundComplete: false });
    });

    await s.user.keyboard("{Backspace}");
    expect(s.back.fn).toHaveBeenLastCalledWith("s1", {
      to: A,
      restore: { outcome: "none", attempts: 0 },
      expectedRollSeq: 11,
    });
  });

  it("6: steps back from round complete after the round's last Heard", async () => {
    const s = setup({ snapshot: { next: null } });
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledWith("s1", expect.objectContaining({ from: A, to: null }));
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: null, next: null, roundComplete: true }));
    foldAdvance(s.store, { seq: 6, from: A, to: null, next: null, roundComplete: true });
    expect(strip().getAttribute("data-strip-state")).toBe("round-complete");
    item("back").focus();
    await s.user.keyboard("{Backspace}");
    expect(s.back.fn).toHaveBeenCalledWith("s1", {
      to: A,
      restore: { outcome: "none", attempts: 0 },
      expectedRollSeq: 7,
    });
  });

  it("7: restores a re-heard station as worked/0 and a re-offered one as no-answer/1", async () => {
    const worked = setup({ snapshot: { roster: [row(A, "K1ABC", { outcome: "worked" }), row(B, "W1AW"), row(C, "N1CCK")] } });
    await landHeard(worked);
    item("heard").focus();
    await worked.user.keyboard("{Backspace}");
    expect(worked.back.fn).toHaveBeenCalledWith("s1", expect.objectContaining({ restore: { outcome: "worked", attempts: 0 } }));
    worked.unmount();

    const noAnswer = setup({
      snapshot: { roster: [row(A, "K1ABC", { outcome: "no-answer", attempts: 1 }), row(B, "W1AW"), row(C, "N1CCK")] },
    });
    await landHeard(noAnswer);
    item("heard").focus();
    await noAnswer.user.keyboard("{Backspace}");
    expect(noAnswer.back.fn).toHaveBeenCalledWith(
      "s1",
      expect.objectContaining({ restore: { outcome: "no-answer", attempts: 1 } }),
    );
  });

  it("8: another console's cursor move above the token empties the stack", async () => {
    const s = setup();
    await landHeard(s);
    act(() => {
      s.store.getState().applyEvent(event(8, "cursor.moved", { checkInId: C }));
    });
    expect(item("back")).toHaveAttribute("aria-disabled", "true");
  });

  it("9a: this console's own set-working empties the stack once it lands", async () => {
    const s = setup();
    await landHeard(s);
    act(() => s.rollCall.current?.setWorking(C));
    expect(s.setWorked.fn).toHaveBeenCalledWith("s1", C, 7);
    await answer(s.setWorked.answers[0], summary({ rollSeq: 8, latestSeq: 8, workingCheckInId: C, next: null }));
    act(() => {
      s.store.getState().applyEvent(event(8, "station.worked-set", { checkInId: C }));
      s.store.getState().applyNext({ type: "next", seq: 8, next: null, roundComplete: false });
    });
    expect(item("back")).toHaveAttribute("aria-disabled", "true");
  });

  it("9b: a round start empties the stack", async () => {
    const s = setup();
    await landHeard(s);
    act(() => {
      s.store.getState().applyEvent(event(8, "round.started", { round: 2 }));
    });
    expect(item("back")).toHaveAttribute("aria-disabled", "true");
  });

  it("10: a receipt whose working station is not the decision's to empties the stack", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers[0], summary({ rollSeq: 8, latestSeq: 8, workingCheckInId: C, next: null }));
    foldAdvance(s.store, { seq: 6, from: A, to: B, next: C });
    act(() => {
      s.store.getState().applyEvent(event(8, "cursor.moved", { checkInId: C }));
      s.store.getState().applyNext({ type: "next", seq: 8, next: null, roundComplete: false });
    });
    expect(item("back")).toHaveAttribute("aria-disabled", "true");
  });

  it("11: drops the entry whose station left the roster, and Back names the one below", async () => {
    const s = setup();
    await landHeard(s);
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers[1], summary({ rollSeq: 9, latestSeq: 9, workingCheckInId: C, next: null }));
    foldAdvance(s.store, { seq: 8, from: B, to: C, next: null });
    expect(item("back").getAttribute("data-back-to")).toBe(B);
    act(() => {
      s.store.getState().applyEvent(event(10, "checkin.removed", { checkInId: B }));
    });
    expect(item("back").getAttribute("data-back-to")).toBe(A);
  });

  it("confirms each step back on channel 1", async () => {
    const s = setup();
    await landHeard(s);
    item("heard").focus();
    await s.user.keyboard("{Backspace}");
    const before = statusRegion().textContent;
    await answer(s.back.answers[0], summary({ rollSeq: 9, latestSeq: 9, workingCheckInId: A, next: B }));
    act(() => {
      s.store.getState().applyEvent(event(8, "station.outcome-set", { checkInId: A, outcome: "none", attempts: 0 }));
      s.store.getState().applyEvent(event(9, "cursor.moved", { checkInId: A }));
      s.store.getState().applyNext({ type: "next", seq: 9, next: B, roundComplete: false });
    });
    expect(statusRegion().textContent).not.toBe(before);
    expect(strip().getAttribute("data-working-key")).toBe(A);
  });
});

describe("NowWorkingStrip — refusals (uncommon path 12)", () => {
  it("a 409 stale-cursor on Advance empties the stack and stands on channel 1", async () => {
    const s = setup();
    await landHeard(s);
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await fail(s.advance.answers[1], problem("/errors/stale-cursor"));
    expect(item("back")).toHaveAttribute("aria-disabled", "true");
    expect(statusRegion().textContent).toBe(messageForProblem({ type: "/errors/stale-cursor", status: 409 }));
    expect(s.getSession).not.toHaveBeenCalled();
    // The flight ended: the next decision goes out.
    await s.user.keyboard("{Enter}");
    expect(s.advance.fn).toHaveBeenCalledTimes(3);
  });

  it("a 409 stale-cursor on Back empties the stack", async () => {
    const s = setup();
    await landHeard(s);
    item("heard").focus();
    await s.user.keyboard("{Backspace}");
    await fail(s.back.answers[0], problem("/errors/stale-cursor"));
    expect(item("back")).toHaveAttribute("aria-disabled", "true");
  });

  it("a 409 station-gone on Back drops that entry and reports it", async () => {
    const s = setup();
    await landHeard(s);
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers[1], summary({ rollSeq: 9, latestSeq: 9, workingCheckInId: C, next: null }));
    foldAdvance(s.store, { seq: 8, from: B, to: C, next: null });
    await s.user.keyboard("{Backspace}");
    await fail(s.back.answers[0], problem("/errors/station-gone"));
    expect(item("back").getAttribute("data-back-to")).toBe(A);
    expect(statusRegion().textContent).toBe(messageForProblem({ type: "/errors/station-gone", status: 409 }));
  });

  it("a network failure leaves the stack untouched and stands on channel 1", async () => {
    const s = setup();
    await landHeard(s);
    item("heard").focus();
    await s.user.keyboard("x");
    await fail(s.advance.answers[1], new TypeError("network"));
    expect(item("back").getAttribute("data-back-to")).toBe(A);
    expect(statusRegion().textContent).toBe(messageForProblem(undefined));
  });

  it("a 409 stale-cursor on Start round empties the stack; cursor-set is reported", async () => {
    const s = setup({ snapshot: { workingCheckInId: null, next: null, roundComplete: true } });
    item("start-round").focus();
    await s.user.keyboard("{Enter}");
    await fail(s.startRound.answers[0], problem("/errors/cursor-set"));
    expect(statusRegion().textContent).toBe(messageForProblem({ type: "/errors/cursor-set", status: 409 }));
    await s.user.keyboard("{Enter}");
    await fail(s.startRound.answers[1], problem("/errors/stale-cursor"));
    expect(statusRegion().textContent).toBe(messageForProblem({ type: "/errors/stale-cursor", status: 409 }));
    expect(item("back")).toHaveAttribute("aria-disabled", "true");
  });

  it("a failure stands past a later success until the next strip decision", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await fail(s.advance.answers[0], problem("/errors/stale-cursor"));
    const failure = statusRegion().textContent;
    // Another console's move and a success this console did not act for (the
    // bar's echo confirmation) change nothing: channel 1 still holds the failure.
    act(() => {
      s.store.getState().applyEvent(event(6, "cursor.moved", { checkInId: C }));
      s.store.getState().applyNext({ type: "next", seq: 6, next: B, roundComplete: false });
    });
    act(() => s.status.current?.confirm("K2ABC checked in."));
    expect(statusRegion().textContent).toBe(failure);
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers[1], summary({ rollSeq: 8, latestSeq: 8, workingCheckInId: B, next: A }));
    foldAdvance(s.store, { seq: 7, from: C, to: B, next: A });
    expect(statusRegion().textContent).not.toBe(failure);
  });
});

describe("NowWorkingStrip — rounds", () => {
  it("starts the round and opens it with the round start's own next, never the store's", async () => {
    const s = setup({ snapshot: { workingCheckInId: null, next: null, roundComplete: true } });
    item("start-round").focus();
    await s.user.keyboard("{Enter}");
    expect(s.startRound.fn).toHaveBeenCalledWith("s1", 5);
    // The store's next still says null (or anything else): the receipt names C.
    await answer(s.startRound.answers[0], summary({ round: 2, rollSeq: 6, latestSeq: 6, workingCheckInId: null, next: C }));
    await waitFor(() => expect(s.advance.fn).toHaveBeenCalledTimes(1));
    expect(s.advance.fn).toHaveBeenCalledWith("s1", {
      outcome: "worked",
      from: null,
      to: C,
      expectedRollSeq: 6,
    });
  });

  it("13a: sends one request when the round start's receipt names nobody", async () => {
    const s = setup({ snapshot: { workingCheckInId: null, next: null, roundComplete: true } });
    item("start-round").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.startRound.answers[0], summary({ round: 2, rollSeq: 6, latestSeq: 6, workingCheckInId: null, next: null }));
    expect(s.advance.fn).not.toHaveBeenCalled();
  });

  it("13b: a failed second step leaves the round started, Start with offered, the failure standing", async () => {
    const s = setup({ snapshot: { workingCheckInId: null, next: null, roundComplete: true } });
    item("start-round").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.startRound.answers[0], summary({ round: 2, rollSeq: 6, latestSeq: 6, workingCheckInId: null, next: C }));
    await waitFor(() => expect(s.advance.fn).toHaveBeenCalledTimes(1));
    await fail(s.advance.answers[0], problem("/errors/session-paused"));
    act(() => {
      s.store.getState().applyEvent(event(6, "round.started", { round: 2 }));
      s.store.getState().applyNext({ type: "next", seq: 6, next: C, roundComplete: false });
    });
    expect(strip().getAttribute("data-strip-state")).toBe("nothing-working");
    expect(itemNames()).toContain("start-with");
    expect(statusRegion().textContent).toBe(messageForProblem({ type: "/errors/session-paused", status: 409 }));
  });

  it("closes the net from round complete behind the one confirmation", async () => {
    const s = setup({ snapshot: { workingCheckInId: null, next: null, roundComplete: true } });
    await s.user.click(item("close-net"));
    const dialog = screen.getByRole("alertdialog");
    expect(s.stripApi.closeSession).not.toHaveBeenCalled();
    await s.user.click(within(dialog).getAllByRole("button")[0] as HTMLElement);
    expect(s.stripApi.closeSession).toHaveBeenCalledWith("s1");
  });
});

describe("NowWorkingStrip — keys and guards", () => {
  it("17a: ignores a held Enter and a held x", async () => {
    const s = setup();
    item("heard").focus();
    fireEvent.keyDown(item("heard"), { key: "Enter", repeat: true });
    fireEvent.keyDown(item("heard"), { key: "x", repeat: true });
    expect(s.advance.fn).not.toHaveBeenCalled();
  });

  it("17b: ignores Backspace within ~400 ms of arriving from an editable field", async () => {
    const s = setup();
    await landHeard(s);
    const field = screen.getByLabelText("elsewhere");
    field.focus();
    s.clock.now = 50_000;
    act(() => item("heard").focus());
    s.clock.now = 50_100;
    fireEvent.keyDown(item("heard"), { key: "Backspace" });
    expect(s.back.fn).not.toHaveBeenCalled();
    s.clock.now = 50_500;
    fireEvent.keyDown(item("heard"), { key: "Backspace" });
    expect(s.back.fn).toHaveBeenCalledTimes(1);
  });

  it("ignores modifier chords and leaves an unhandled key's default alone", async () => {
    const s = setup();
    item("heard").focus();
    const chord = fireEvent.keyDown(item("heard"), { key: "x", ctrlKey: true });
    expect(chord).toBe(true);
    const other = fireEvent.keyDown(item("heard"), { key: "q" });
    expect(other).toBe(true);
    expect(s.advance.fn).not.toHaveBeenCalled();
  });
});

describe("NowWorkingStrip — inline choosers", () => {
  it("p opens the precedence menu with the current one checked; choosing sends only that key", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("p");
    expect(item("precedence")).toHaveAttribute("aria-haspopup", "menu");
    expect(item("precedence")).toHaveAttribute("aria-expanded", "true");
    const menu = document.getElementById(item("precedence").getAttribute("aria-controls") ?? "");
    expect(menu).toHaveAttribute("role", "menu");
    const radios = within(menu as HTMLElement).getAllByRole("menuitemradio");
    expect(radios.map((r) => r.getAttribute("aria-checked"))).toEqual(["true", "false", "false"]);
    await s.user.click(radios[1] as HTMLElement);
    expect(s.stripApi.updateCheckIn).toHaveBeenCalledWith("s1", A, {
      callsign: "K1ABC",
      precedence: "priority",
      expectedVersion: 2,
    });
    expect(item("precedence")).toHaveAttribute("aria-expanded", "false");
    expect(document.activeElement).toBe(item("heard"));
  });

  it("t opens the traffic spinbutton; Enter commits the count", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("t");
    const spin = within(strip()).getByRole("spinbutton");
    expect(document.activeElement).toBe(spin);
    await s.user.clear(spin);
    await s.user.type(spin, "3{Enter}");
    expect(s.stripApi.updateCheckIn).toHaveBeenCalledWith("s1", A, {
      callsign: "K1ABC",
      traffic: 3,
      expectedVersion: 2,
    });
    expect(document.activeElement).toBe(item("heard"));
  });

  it("Esc closes a chooser without committing and returns focus to the toolbar", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("t");
    await s.user.keyboard("5{Escape}");
    expect(within(strip()).queryByRole("spinbutton")).toBeNull();
    expect(s.stripApi.updateCheckIn).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(item("heard"));
  });

  it("Tab closes a chooser without committing, and focus moves on in tab order", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("t");
    await s.user.keyboard("5");
    await s.user.tab();
    expect(within(strip()).queryByRole("spinbutton")).toBeNull();
    expect(item("traffic")).toHaveAttribute("aria-expanded", "false");
    expect(s.stripApi.updateCheckIn).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(document.querySelector("[data-after]"));

    item("heard").focus();
    await s.user.keyboard("p");
    expect(within(strip()).getByRole("menu")).toBeInTheDocument();
    await s.user.tab();
    expect(within(strip()).queryByRole("menu")).toBeNull();
    expect(item("precedence")).toHaveAttribute("aria-expanded", "false");
    expect(s.stripApi.updateCheckIn).not.toHaveBeenCalled();
  });

  it("a pointer press outside an open chooser closes it without committing", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("t");
    await s.user.keyboard("5");
    await s.user.click(screen.getByLabelText("elsewhere"));
    expect(within(strip()).queryByRole("spinbutton")).toBeNull();
    expect(item("traffic")).toHaveAttribute("aria-expanded", "false");
    expect(document.activeElement).toBe(screen.getByLabelText("elsewhere"));

    item("heard").focus();
    await s.user.keyboard("p");
    await s.user.pointer({ keys: "[MouseLeft]", target: document.body });
    expect(within(strip()).queryByRole("menu")).toBeNull();
    expect(item("precedence")).toHaveAttribute("aria-expanded", "false");
    expect(s.stripApi.updateCheckIn).not.toHaveBeenCalled();
  });

  it("a pointer press inside a chooser that is cancelled, not released, leaves Tab able to close it", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("t");
    const spin = within(strip()).getByRole("spinbutton");
    // A touch that turns into a scroll ends in pointercancel; no pointerup follows.
    fireEvent.pointerDown(spin);
    fireEvent.pointerCancel(spin);
    await s.user.tab();
    expect(within(strip()).queryByRole("spinbutton")).toBeNull();
    expect(item("traffic")).toHaveAttribute("aria-expanded", "false");
    expect(s.stripApi.updateCheckIn).not.toHaveBeenCalled();
  });

  it("a press on the open chooser's own button still closes it, once", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("t");
    await s.user.click(item("traffic"));
    expect(within(strip()).queryByRole("spinbutton")).toBeNull();
    expect(item("traffic")).toHaveAttribute("aria-expanded", "false");
  });

  it("Staying is a menu of two; Report a popover with a labelled field", async () => {
    const s = setup();
    await s.user.click(item("staying"));
    const menu = document.getElementById(item("staying").getAttribute("aria-controls") ?? "");
    const radios = within(menu as HTMLElement).getAllByRole("menuitemradio");
    expect(radios).toHaveLength(2);
    await s.user.click(radios[0] as HTMLElement);
    expect(s.stripApi.updateCheckIn).toHaveBeenLastCalledWith("s1", A, {
      callsign: "K1ABC",
      staying: "staying-for-comments",
      expectedVersion: 2,
    });

    await s.user.click(item("report"));
    const field = within(strip()).getByRole("textbox");
    await s.user.type(field, "59{Enter}");
    expect(s.stripApi.updateCheckIn).toHaveBeenLastCalledWith("s1", A, {
      callsign: "K1ABC",
      signalReport: "59",
      expectedVersion: 2,
    });
  });

  it("reports a refused chooser commit on channel 1 and changes nothing", async () => {
    const s = setup();
    s.stripApi.updateCheckIn.mockRejectedValueOnce(problem("/errors/stale-version"));
    await s.user.click(item("precedence"));
    const menu = document.getElementById(item("precedence").getAttribute("aria-controls") ?? "");
    await s.user.click(within(menu as HTMLElement).getAllByRole("menuitemradio")[2] as HTMLElement);
    await waitFor(() =>
      expect(statusRegion().textContent).toBe(messageForProblem({ type: "/errors/stale-version", status: 409 })),
    );
    expect(s.store.getState().session.roster[0]?.precedence).toBe("routine");
  });
});

describe("NowWorkingStrip — set-working", () => {
  it("lifts a standing failure's hold when this console's own set-working lands, and confirms", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await fail(s.advance.answers[0], new TypeError("network"));
    const failure = statusRegion().textContent;
    let accepted: boolean | undefined;
    act(() => {
      accepted = s.rollCall.current?.setWorking(C);
    });
    expect(accepted).toBe(true);
    await answer(s.setWorked.answers[0], summary({ rollSeq: 6, latestSeq: 6, workingCheckInId: C, next: B }));
    act(() => {
      s.store.getState().applyEvent(event(6, "station.worked-set", { checkInId: C }));
      s.store.getState().applyNext({ type: "next", seq: 6, next: B, roundComplete: false });
    });
    expect(statusRegion().textContent).not.toBe(failure);
    expect(statusRegion().textContent).not.toBe("");
  });

  it.each(["catching-up", "out-of-sync"] as const)("refuses set-working while %s, posts nothing and says why", (transport) => {
    const s = setup({ transport });
    let accepted: boolean | undefined;
    act(() => {
      accepted = s.rollCall.current?.setWorking(C);
    });
    expect(accepted).toBe(false);
    expect(s.setWorked.fn).not.toHaveBeenCalled();
    expect(statusRegion().textContent).not.toBe("");
  });

  it("refuses set-working while a decision is in flight, posts nothing and says why", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    expect(statusRegion().textContent).toBe("");
    let accepted: boolean | undefined;
    act(() => {
      accepted = s.rollCall.current?.setWorking(C);
    });
    expect(accepted).toBe(false);
    expect(s.setWorked.fn).not.toHaveBeenCalled();
    expect(statusRegion().textContent).not.toBe("");
    // The refusal is not a failure: the in-flight decision's confirmation still lands.
    await answer(s.advance.answers[0], summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    const refusal = statusRegion().textContent;
    foldAdvance(s.store, { seq: 6, from: A, to: B, next: C });
    expect(statusRegion().textContent).not.toBe(refusal);
  });
});

describe("NowWorkingStrip — review findings", () => {
  it("treats this console's own lock on the working station as no lock", () => {
    const s = setup({ editing: A });
    act(() => {
      s.store.getState().applyLock({ checkInId: A, holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" });
    });
    expect(strip().querySelector("[data-strip-editing]")).toBeNull();
    for (const name of ["report", "staying", "traffic", "precedence"]) {
      expect(item(name)).not.toHaveAttribute("aria-disabled");
    }
  });

  it("t on a locked working station reports the lock on channel 1, as a click does", async () => {
    const s = setup();
    act(() => {
      s.store.getState().applyLock({ checkInId: A, holderCallsign: "KC1ABC", expiresAt: "2099-01-01T00:00:00Z" });
    });
    item("heard").focus();
    await s.user.keyboard("t");
    expect(within(strip()).queryByRole("spinbutton")).toBeNull();
    expect(s.stripApi.updateCheckIn).not.toHaveBeenCalled();
    expect(statusRegion().textContent).not.toBe("");
  });

  it("a lock refusal replaces channel 1's text but leaves a standing failure's hold in place", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await fail(s.advance.answers.at(-1), new TypeError("network"));
    const failure = statusRegion().textContent;
    act(() => {
      s.store.getState().applyLock({ checkInId: A, holderCallsign: "KC1ABC", expiresAt: "2099-01-01T00:00:00Z" });
    });
    await s.user.click(item("traffic"));
    const refusal = statusRegion().textContent;
    expect(refusal).not.toBe(failure);
    // A later success this console did not act for still confirms nothing: nothing
    // was committed to lift the hold.
    act(() => s.status.current?.confirm("K2ABC checked in."));
    expect(statusRegion().textContent).toBe(refusal);
  });

  it("with stations on the roster and nobody next, nothing is working and no Start with is offered", () => {
    setup({ snapshot: { workingCheckInId: null, next: null } });
    expect(strip().getAttribute("data-strip-state")).toBe("nothing-working");
    expect(itemNames()).toEqual(["back"]);
  });

  it("stops reclaiming focus once the toolbar has gone with focus inside it", () => {
    // A Logger's toolbar is the working station's choosers: it goes with the station.
    const s = setup({ role: "logger" });
    item("report").focus();
    act(() => {
      s.store.getState().applyEvent(event(6, "checkin.removed", { checkInId: A }));
    });
    expect(within(strip()).queryByRole("toolbar")).toBeNull();
    act(() => {
      s.store.getState().applyEvent(event(7, "checkin.added", { checkInId: "ci-z", callsign: "K9ZZZ" }));
    });
    act(() => {
      s.store.getState().applyEvent(event(8, "session.note-set", { note: "unrelated" }));
    });
    expect(document.activeElement).toBe(document.body);
  });

  it("accepts the single-key accelerators under Shift or Caps Lock", () => {
    const s = setup();
    item("heard").focus();
    fireEvent.keyDown(item("heard"), { key: "X" });
    expect(s.advance.fn).toHaveBeenCalledTimes(1);
    expect(s.advance.fn.mock.calls[0]?.[1]).toMatchObject({ outcome: "no-answer" });
  });

  it("starts a chooser fresh when the operator switches from one to another", async () => {
    const s = setup({ snapshot: { roster: [row(A, "K1ABC", { signalReport: "59" }), row(B, "W1AW"), row(C, "N1CCK")] } });
    await s.user.click(item("traffic"));
    expect((within(strip()).getByRole("spinbutton") as HTMLInputElement).value).toBe("0");
    await s.user.click(item("report"));
    const report = within(strip()).getByRole("textbox") as HTMLInputElement;
    expect(report.value).toBe("59");
    expect(document.activeElement).toBe(report);
  });

  it("returns focus to the toolbar when the station changes under an open chooser", async () => {
    const s = setup();
    await s.user.click(item("precedence"));
    expect(within(strip()).queryByRole("menu")).not.toBeNull();
    act(() => {
      s.store.getState().applyEvent(event(6, "cursor.moved", { checkInId: B }));
    });
    expect(within(strip()).queryByRole("menu")).toBeNull();
    expect(document.activeElement).toBe(item("heard"));
  });

  it("ends the flight without confirming when the refetch finds no session", async () => {
    const s = setup();
    s.getSession.mockResolvedValue(null);
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await answer(s.advance.answers.at(-1), summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }));
    const before = statusRegion().textContent;
    await act(async () => {
      s.timers.splice(0).forEach((fire) => fire());
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(s.rollCall.current?.busy).toBe(false);
    expect(statusRegion().textContent).toBe(before);
  });

  it("says that the working station left even while a failure stands", async () => {
    const s = setup();
    item("heard").focus();
    await s.user.keyboard("{Enter}");
    await fail(s.advance.answers.at(-1), new TypeError("network"));
    const failure = statusRegion().textContent;
    act(() => {
      s.store.getState().applyEvent(event(6, "checkin.removed", { checkInId: A }));
    });
    await waitFor(() => expect(statusRegion().textContent).not.toBe(failure));
  });
});

// A server that never answers: through the real API module, the bound ends the
// roll call's flight and the claim, so the strip's next decision goes out.
describe("NowWorkingStrip — a request that never answers", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  function setupUnanswered(
    route: (url: string, init: RequestInit | undefined) => RouteAnswer,
    snapshot: Record<string, unknown> = {},
  ) {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const fetchMock = routedFetch(route);
    vi.stubGlobal("fetch", fetchMock);
    const store = createSessionStore();
    store.getState().seedFromSnapshot(summary({ viewerRole: "net-control", ...snapshot }));
    store.getState().setConnection("live");
    const landingTimers: (() => void)[] = [];
    const scheduleTimeout: ScheduleTimeout = (fn) => {
      landingTimers.push(fn);
      return () => {
        const index = landingTimers.indexOf(fn);
        if (index !== -1) {
          landingTimers.splice(index, 1);
        }
      };
    };
    const rollCall: { current: RollCall | null } = { current: null };
    const status: { current: DecisionStatus | null } = { current: null };
    render(
      <Harness
        store={store}
        api={DEFAULT_ROLL_CALL_API}
        stripApi={{ updateCheckIn, closeSession, claimControl, getSession } as unknown as StripApi}
        scheduleTimeout={scheduleTimeout}
        now={() => 10_000}
        editing={null}
        onRollCall={(current) => {
          rollCall.current = current;
        }}
        onStatus={(current) => {
          status.current = current;
        }}
      />,
    );
    const sent = (path: string) => fetchMock.mock.calls.filter(([url]) => url === `/api/net-sessions/s1${path}`).length;
    const elapse = async (ms: number) => {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(ms);
      });
    };
    const stands = (): boolean => failureStands(() => status.current, () => statusRegion().textContent);
    // A click, not a keystroke: user-event's async wrapper waits on a timer the fake clock holds.
    const press = (name: string): void => {
      act(() => {
        fireEvent.click(item(name));
      });
    };
    const expectDecisionsEnabled = (): void => {
      for (const name of ["heard", "no-answer"]) {
        expect(item(name)).not.toHaveAttribute("aria-disabled");
      }
    };
    return { store, rollCall, press, sent, elapse, stands, landingTimers, expectDecisionsEnabled };
  }

  it("ends the flight of a Heard, next that never answers, and the next press sends", async () => {
    const s = setupUnanswered(() => "hang");
    s.press("heard");
    expect(s.sent("/advance")).toBe(1);
    expect(s.rollCall.current?.busy).toBe(true);
    // Held by the flight: this is what the bound has to give back.
    s.press("no-answer");
    expect(s.sent("/advance")).toBe(1);

    await s.elapse(REQUEST_TIMEOUT_MS);

    expect(s.rollCall.current?.busy).toBe(false);
    expect(s.stands()).toBe(true);
    s.expectDecisionsEnabled();
    s.press("heard");
    expect(s.sent("/advance")).toBe(2);
    await s.elapse(REQUEST_TIMEOUT_MS);
    s.press("no-answer");
    expect(s.sent("/advance")).toBe(3);
  });

  it("ends the flight when the landing refetch never answers, and the next press sends", async () => {
    const s = setupUnanswered((url) =>
      url === "/api/net-sessions/s1/advance"
        ? jsonResponse(200, summary({ rollSeq: 7, latestSeq: 7, workingCheckInId: B, next: C }))
        : "hang",
    );
    s.press("heard");
    await s.elapse(0);
    // The answer arrived but its events never folded: the landing wait is armed.
    expect(s.rollCall.current?.busy).toBe(true);
    expect(s.landingTimers).toHaveLength(1);

    await act(async () => {
      s.landingTimers.slice().forEach((fire) => fire());
    });
    expect(s.sent("")).toBe(1);
    // Held by the flight: this is what the bound has to give back.
    s.press("no-answer");
    expect(s.sent("/advance")).toBe(1);
    await s.elapse(REQUEST_TIMEOUT_MS);

    expect(s.rollCall.current?.busy).toBe(false);
    expect(s.stands()).toBe(true);
    s.expectDecisionsEnabled();
    s.press("no-answer");
    expect(s.sent("/advance")).toBe(2);
  });

  it("lets a Take control that never answers go, and a second Take control sends", async () => {
    const s = setupUnanswered(() => "hang", { controlState: "stalled" });
    s.press("take-control");
    expect(s.sent("/claim-control")).toBe(1);

    await s.elapse(REQUEST_TIMEOUT_MS);

    expect(s.stands()).toBe(true);
    s.press("take-control");
    expect(s.sent("/claim-control")).toBe(2);
  });
});

// A late callbook fill bumps the working station's version, so a chooser commit
// made just after the add can meet a stale version once. One retry with the
// folded version, guarded on the chooser's own field.
describe("NowWorkingStrip — a chooser's stale version is retried once", () => {
  const choosers = [
    {
      name: "precedence",
      body: { precedence: "priority" },
      moved: { precedence: "emergency" },
      commit: async (s: Setup) => {
        await s.user.click(item("precedence"));
        const menu = document.getElementById(item("precedence").getAttribute("aria-controls") ?? "");
        await s.user.click(within(menu as HTMLElement).getAllByRole("menuitemradio")[1] as HTMLElement);
      },
    },
    {
      name: "staying",
      body: { staying: "staying-for-comments" },
      moved: { staying: "staying-for-comments" },
      commit: async (s: Setup) => {
        await s.user.click(item("staying"));
        const menu = document.getElementById(item("staying").getAttribute("aria-controls") ?? "");
        await s.user.click(within(menu as HTMLElement).getAllByRole("menuitemradio")[0] as HTMLElement);
      },
    },
    {
      name: "traffic",
      body: { traffic: 3 },
      moved: { traffic: 7 },
      commit: async (s: Setup) => {
        await s.user.click(item("traffic"));
        const spin = within(strip()).getByRole("spinbutton");
        await s.user.clear(spin);
        await s.user.type(spin, "3{Enter}");
      },
    },
    {
      name: "report",
      body: { signalReport: "59" },
      moved: { signalReport: "57" },
      commit: async (s: Setup) => {
        await s.user.click(item("report"));
        await s.user.type(within(strip()).getByRole("textbox"), "59{Enter}");
      },
    },
  ];

  /** The owner summary a refetch returns: newer, the working station's fill landed. */
  function refetched(extra: Record<string, unknown> = {}): SessionSummaryBody {
    return summary({
      latestSeq: 20,
      roster: [
        row(A, "K1ABC", { name: "Hiram", location: "Newington", version: 3, ...extra }),
        row(B, "W1AW"),
        row(C, "N1CCK"),
      ],
    });
  }

  const stands = (s: Setup): boolean => failureStands(() => s.status.current, () => statusRegion().textContent);

  describe.each(choosers)("$name", ({ body, moved, commit }) => {
    it("retries once with the folded version and the same change, and confirms", async () => {
      const s = setup();
      s.stripApi.updateCheckIn.mockRejectedValueOnce(problem("/errors/stale-version"));
      s.stripApi.getSession.mockResolvedValue(refetched());

      await commit(s);

      await waitFor(() => expect(s.stripApi.updateCheckIn).toHaveBeenCalledTimes(2));
      expect(s.stripApi.getSession).toHaveBeenCalledWith("s1");
      expect(s.stripApi.updateCheckIn.mock.calls[0]).toEqual(["s1", A, { callsign: "K1ABC", ...body, expectedVersion: 2 }]);
      expect(s.stripApi.updateCheckIn.mock.calls[1]).toEqual(["s1", A, { callsign: "K1ABC", ...body, expectedVersion: 3 }]);
      await act(async () => {
        await Promise.resolve();
      });
      // Something was said for the retry's success; read before the probe writes over it.
      expect(statusRegion().textContent).not.toBe("");
      expect(stands(s)).toBe(false);
    });

    it("applies nothing on a second 409 and never sends a third", async () => {
      const s = setup();
      s.stripApi.updateCheckIn
        .mockRejectedValueOnce(problem("/errors/stale-version"))
        .mockRejectedValueOnce(problem("/errors/stale-version"));
      // A second refetch would show a newer version: only a one-retry rule stops here.
      s.stripApi.getSession.mockResolvedValueOnce(refetched()).mockResolvedValue(refetched({ version: 4 }));

      await commit(s);

      await waitFor(() => expect(s.stripApi.updateCheckIn).toHaveBeenCalledTimes(2));
      await waitFor(() => expect(stands(s)).toBe(true));
      expect(s.stripApi.updateCheckIn).toHaveBeenCalledTimes(2);
    });

    it("retries when only another chooser's field moved", async () => {
      const s = setup();
      const other = "precedence" in body ? { traffic: 9 } : { precedence: "emergency" };
      s.stripApi.updateCheckIn.mockRejectedValueOnce(problem("/errors/stale-version"));
      s.stripApi.getSession.mockResolvedValue(refetched(other));

      await commit(s);

      await waitFor(() => expect(s.stripApi.updateCheckIn).toHaveBeenCalledTimes(2));
    });

    it.each([
      ["the field moved under the operator", () => refetched(moved), "/errors/stale-version"],
      ["the folded version is not newer", () => refetched({ version: 2 }), "/errors/stale-version"],
      ["the refusal is a held lock", () => refetched(), "/errors/lock-held"],
      ["the refusal is the timeout", () => refetched(), "/errors/request-timeout"],
      [
        "the row is gone",
        () => summary({ latestSeq: 20, workingCheckInId: B, roster: [row(B, "W1AW"), row(C, "N1CCK")] }),
        "/errors/stale-version",
      ],
      ["the refetch is signed out", () => null, "/errors/stale-version"],
    ])("does not retry when %s", async (_, answer, refusal) => {
      const s = setup();
      s.stripApi.updateCheckIn.mockRejectedValueOnce(problem(refusal));
      s.stripApi.getSession.mockResolvedValue(answer());

      await commit(s);

      await waitFor(() => expect(stands(s)).toBe(true));
      expect(s.stripApi.updateCheckIn).toHaveBeenCalledTimes(1);
    });

    it("does not retry over a callsign corrected under the operator, and keeps the correction", async () => {
      const s = setup();
      s.stripApi.updateCheckIn.mockRejectedValueOnce(problem("/errors/stale-version"));
      // The update carries the callsign captured at commit: a retry would write the old one back.
      s.stripApi.getSession.mockResolvedValue(refetched({ callsign: "K1ABD" }));

      await commit(s);
      await waitFor(() => expect(s.stripApi.getSession).toHaveBeenCalledTimes(1));
      // Past the refetch's fold and any send that would follow it.
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });

      expect(s.stripApi.updateCheckIn).toHaveBeenCalledTimes(1);
      expect(stands(s)).toBe(true);
      expect(s.store.getState().session.roster.find((entry) => entry.checkInId === A)?.callsign).toBe("K1ABD");
    });

    it("does not retry when the refetch fails", async () => {
      const s = setup();
      s.stripApi.updateCheckIn.mockRejectedValueOnce(problem("/errors/stale-version"));
      s.stripApi.getSession.mockRejectedValue(new TypeError("offline"));

      await commit(s);

      await waitFor(() => expect(stands(s)).toBe(true));
      expect(s.stripApi.updateCheckIn).toHaveBeenCalledTimes(1);
    });
  });

  it("retries on the station it committed on, though the working station moved meanwhile", async () => {
    const s = setup();
    const refusal = deferredRejection();
    s.stripApi.updateCheckIn.mockReturnValueOnce(refusal.promise);
    // The refetch keeps the move, so the retry's own seed cannot put A back to working.
    s.stripApi.getSession.mockResolvedValue({ ...refetched(), workingCheckInId: B, next: C, rollSeq: 6 });

    await choosers[0]!.commit(s);
    foldAdvance(s.store, { seq: 6, from: A, to: B, next: C });
    await act(async () => {
      refusal.reject(problem("/errors/stale-version"));
      await Promise.resolve();
    });

    await waitFor(() => expect(s.stripApi.updateCheckIn).toHaveBeenCalledTimes(2));
    expect(s.store.getState().session.workingCheckInId).toBe(B);
    expect(s.stripApi.updateCheckIn.mock.calls[1]?.[1]).toBe(A);
  });
});

function deferredRejection(): { promise: Promise<SessionSummaryBody>; reject: (error: unknown) => void } {
  let reject!: (error: unknown) => void;
  const promise = new Promise<SessionSummaryBody>((_, rej) => {
    reject = rej;
  });
  return { promise, reject };
}
