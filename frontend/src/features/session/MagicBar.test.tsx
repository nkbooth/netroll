// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ProblemError } from "../auth/authApi";
import { createRef } from "react";

import { MagicBar } from "./MagicBar";
import { useDecisionStatus } from "./decisionStatus";
import type { MagicBarHandle, MagicBarProps } from "./MagicBar";
import type { ActionApi } from "./magicBarActions";
import { LOOKUP_SOURCE_PHRASES, stationOption } from "./magicBarActions";
import { MAX_VIA_CHARS } from "./ViaPicker";
import type { CheckInAutofill } from "./sessionApi";
import { createSessionStore, selectRoster } from "./sessionStore";
import { reportShapeForMode } from "./signalReport";
import type { CheckinAddedEvent, EnrichmentSource, SessionSummaryBody } from "./sessionWire";
import { messageForProblemType } from "../../errors/problemMessages";
import { expectNoAxeViolations } from "../../test/axe";
import { failureStands } from "../../test/decisionStatusProbe";
import { routedFetch } from "../../test/hangingFetch";
import type { DecisionStatus } from "./decisionStatus";
import { REQUEST_TIMEOUT_MS } from "../../api/client";
import { jsonResponse } from "../../test/fetchStubs";

/**
 * Magic bar tests. Behaviour first: they assert store pending and rollback
 * state, focus, call arguments, the POST body, ARIA relationships and the state
 * attributes the bar exposes — never label, hint, option or status wording.
 */

const uuid = (n: number): string =>
  `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;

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

function echolinkWay() {
  return {
    ...hfWay(),
    id: "00000000-0000-0000-0000-000000001606",
    position: 1,
    kind: "echolink",
    plannedFrequencyHz: null,
    band: null,
    mode: null,
    node: "N1CCK-R",
  };
}

function row(n: number, callsign: string, extra: Record<string, unknown> = {}) {
  return {
    checkInId: uuid(n),
    callsign,
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: uuid(200),
    source: "staff" as const,
    staying: "in-and-out" as const,
    precedence: "routine" as const,
    worked: false,
    outcome: "none" as const,
    attempts: 0,
    outcomeHistory: [],
    version: 3,
    corrections: [],
    ...extra,
  };
}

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
    viewerRole: "net-control",
    definition: {
      title: "Sunday Traffic Net",
      connections: [hfWay()],
      netCategory: "traffic",
      netType: "open",
    },
    ...overrides,
  } as SessionSummaryBody;
}

/** A promise whose settlement the test drives. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** A store seeded with `overrides` and a live transport (a fresh store starts catching up). */
function seededStore(overrides: Partial<SessionSummaryBody> = {}) {
  const store = createSessionStore();
  store.getState().seedFromSnapshot(summary(overrides));
  store.getState().setConnection("live");
  return store;
}

/** A controllable fake clock: the test fires the armed timeouts by hand. */
function fakeClock() {
  const armed: Array<() => void> = [];
  const scheduleTimeout = (fn: () => void): (() => void) => {
    armed.push(fn);
    return () => {
      const i = armed.indexOf(fn);
      if (i >= 0) armed.splice(i, 1);
    };
  };
  return { scheduleTimeout, fireAll: () => armed.slice().forEach((fn) => fn()), armed };
}

/** One deferred answer per looked-up callsign, settled by the test in any order. */
function keyedAnswers() {
  const pending = new Map<string, ReturnType<typeof deferred<CheckInAutofill>>>();
  const forCallsign = (callsign: string) => {
    const existing = pending.get(callsign);
    if (existing !== undefined) {
      return existing;
    }
    const created = deferred<CheckInAutofill>();
    pending.set(callsign, created);
    return created;
  };
  return {
    lookup: (_: string, callsign: string) => forCallsign(callsign).promise,
    asked: (callsign: string) => pending.has(callsign),
    answer: (callsign: string, value: CheckInAutofill) => forCallsign(callsign).resolve(value),
  };
}

const NOT_FOUND: CheckInAutofill = { name: null, location: null, outcome: "not-found", source: null };

function found(name: string, location: string): CheckInAutofill {
  return { name, location, outcome: "found", source: "qrz" };
}

function fakeApi() {
  const api = {
    updateCheckIn: vi.fn().mockResolvedValue(summary()),
    removeCheckIn: vi.fn().mockResolvedValue(summary()),
    moderateCheckIn: vi.fn().mockResolvedValue(summary()),
    changeFrequency: vi.fn().mockResolvedValue(summary()),
    closeSession: vi.fn().mockResolvedValue(summary()),
    handOffControl: vi.fn().mockResolvedValue(summary()),
    grantRole: vi.fn().mockResolvedValue({ accountId: uuid(0x60), role: "relay" }),
    revokeRole: vi.fn().mockResolvedValue(undefined),
    reorderRoster: vi.fn().mockResolvedValue(summary()),
    setRosterOrderMode: vi.fn().mockResolvedValue(summary()),
    claimControl: vi.fn().mockResolvedValue(summary()),
    getSession: vi.fn().mockResolvedValue(null),
  };
  return { ...api, asApi: api as unknown as ActionApi };
}

let minted = 0;

function renderBar(
  store: ReturnType<typeof createSessionStore>,
  props: Partial<MagicBarProps> = {},
) {
  minted = 0;
  return render(
    <div>
      <button type="button">elsewhere</button>
      <MagicBar
        sessionId="abc"
        store={store}
        scheduleTimeout={fakeClock().scheduleTimeout}
        mintClientEventId={() => uuid(0xc0 + (minted += 1))}
        lookup={() => Promise.resolve(NOT_FOUND)}
        lookupDelayMs={0}
        {...props}
      />
    </div>,
  );
}

const bar = (): HTMLElement => screen.getByRole("combobox");
const options = (): HTMLElement[] => screen.queryAllByRole("option");
const decision = (): HTMLElement =>
  document.querySelector("[data-decision-status]") as HTMLElement;
const chips = (): Element[] => [...document.querySelectorAll("[data-chain-chip]")];

function postBodies(fetchMock: ReturnType<typeof vi.fn>): Record<string, unknown>[] {
  return fetchMock.mock.calls
    .filter(([, init]) => (init as RequestInit | undefined)?.method === "POST")
    .map(([, init]) => JSON.parse((init as RequestInit).body as string) as Record<string, unknown>);
}

const setWidth = (width: number): void => {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
};

function checkinAdded(seq: number, checkInId: string, callsign: string, clientEventId: string): CheckinAddedEvent {
  return {
    seq,
    kind: "checkin.added",
    actorId: uuid(200),
    at: "2026-07-16T00:00:05Z",
    payload: { checkInId, callsign, clientEventId },
  } as CheckinAddedEvent;
}

afterEach(() => {
  vi.unstubAllGlobals();
  setWidth(1024);
  try {
    window.localStorage.removeItem("netroll.keyboardShortcuts");
  } catch {
    // jsdom storage always exists; nothing to restore otherwise.
  }
});

// --- Structure --------------------------------------------------------------

describe("MagicBar structure", () => {
  it("is a form holding an ARIA 1.2 combobox wired to its listbox", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());

    expect(screen.getByRole("form")).toContainElement(bar());
    expect(bar()).toHaveAttribute("aria-autocomplete", "list");
    expect(bar()).toHaveAttribute("aria-expanded", "false");
    const described = (bar().getAttribute("aria-describedby") ?? "").split(" ").filter(Boolean);
    expect(described.length).toBeGreaterThanOrEqual(2);
    for (const id of described) {
      expect(document.getElementById(id)).not.toBeNull();
    }

    await user.type(bar(), "clo");

    expect(bar()).toHaveAttribute("aria-expanded", "true");
    const listbox = screen.getByRole("listbox");
    expect(bar().getAttribute("aria-controls")).toBe(listbox.id);
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
  });

  it("groups results by kind, each group labelled by a heading inside it", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }));

    await user.type(bar(), "W1AW");

    const groups = within(screen.getByRole("listbox")).getAllByRole("group");
    expect(groups.map((group) => group.getAttribute("data-group"))).toEqual(["go-to", "check-in"]);
    for (const group of groups) {
      const heading = document.getElementById(group.getAttribute("aria-labelledby") ?? "");
      expect(heading).not.toBeNull();
      expect(group).toContainElement(heading);
      expect(heading?.textContent).not.toBe("");
    }
  });

  it("hides the match underline from assistive tech and names each option whole", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());

    await user.type(bar(), "prec");
    const option = options()[0] as HTMLElement;
    const marks = [...option.querySelectorAll("span")];
    expect(marks.length).toBeGreaterThan(0);
    for (const mark of marks) {
      expect(mark).toHaveAttribute("aria-hidden", "true");
    }
    expect(option).toHaveAccessibleName(option.getAttribute("aria-label") ?? "");
  });

  it("closes the results when focus leaves the bar", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());

    await user.type(bar(), "clo");
    await user.click(screen.getByRole("button", { name: "elsewhere" }));

    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
    expect(bar()).toHaveAttribute("aria-expanded", "false");
  });

  it("has no WCAG 2.1 AA violations, closed or with results open", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const { container } = renderBar(seededStore({ roster: [row(0x10, "W1AW")] }));
    await expectNoAxeViolations(container);
    await user.type(bar(), "W1AW");
    await expectNoAxeViolations(container);
  });

  it("has no WCAG 2.1 AA violations with nothing matching, and controls no missing popup", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const { container } = renderBar(seededStore({ roster: [row(0x10, "W1AW")] }));

    await user.type(bar(), "xyzzy");
    expect(options()).toHaveLength(0);
    const controls = bar().getAttribute("aria-controls");
    if (controls !== null) {
      expect(document.getElementById(controls)).not.toBeNull();
    }
    await expectNoAxeViolations(container);
  });

  it("bounds its inputs and the staying toggle in the control border, not the hairline", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());
    await user.type(bar(), "KB1VTR");

    expect(bar().getAttribute("style")).toMatch(/border[^;]*var\(--control-border\)/);
    const group = screen.getByRole("radiogroup", { name: /staying/i });
    const segments = within(group).getAllByRole("radio")[0]?.parentElement;
    expect(segments?.getAttribute("style")).toMatch(/border[^;]*var\(--control-border\)/);
  });

  it("shows a focus indicator on every text field it owns", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());
    await user.type(bar(), "KB1VTR");

    const fields = within(screen.getByRole("form")).getAllByRole("textbox");
    expect(fields.length).toBeGreaterThanOrEqual(2);
    for (const field of fields) {
      field.focus();
      if (field === bar()) {
        // The bar draws its own ring and halo in place of the global outline.
        expect(field.style.outline).toContain("var(--focus-ring)");
        expect(field.style.boxShadow).toContain("var(--accent)");
      } else {
        // The other fields keep the stylesheet's :focus-visible ring: nothing inline suppresses it.
        expect(field.style.outline).toBe("");
        expect(field.style.boxShadow).toBe("");
      }
    }
  });
});

// --- States -----------------------------------------------------------------

describe("MagicBar states", () => {
  it("is rendered but disabled before the net starts", () => {
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ lifecycle: "scheduled", startedAt: null }));
    expect(bar()).toBeDisabled();
  });

  it("is not rendered once the net is closed", () => {
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ lifecycle: "closed", closedAt: "2026-07-16T01:00:00Z" }));
    expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
  });

  it("keeps typing out of sync but makes Check in and every write action inert", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    const api = fakeApi();
    const store = seededStore();
    store.getState().setConnection("out-of-sync");
    renderBar(store, { api: api.asApi });

    await user.type(bar(), "KB1VTR");
    const top = options()[0];
    expect(top).toHaveAttribute("data-result-kind", "check-in");
    expect(top).toHaveAttribute("aria-disabled", "true");
    await user.keyboard("{Enter}");
    expect(store.getState().pending.size).toBe(0);
    expect(fetchMock).not.toHaveBeenCalled();
    expect(bar()).toHaveValue("KB1VTR");

    await user.clear(bar());
    await user.type(bar(), "reorder");
    expect(options()[0]).toHaveAttribute("aria-disabled", "true");
    await user.keyboard("{Enter}");
    expect(api.reorderRoster).not.toHaveBeenCalled();
  });

  it("offers Go to but no Check in while the net is stalled", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ controlState: "stalled", roster: [row(0x10, "W1AW")] }));

    await user.type(bar(), "W1AW");
    expect(options().map((o) => o.getAttribute("data-result-kind"))).toEqual(["go-to"]);
    await user.clear(bar());
    await user.type(bar(), "KB1VTR");
    expect(options().some((o) => o.getAttribute("data-result-kind") === "check-in")).toBe(false);
  });

  it("is one full-width field with a Check in button and no optional fields on a phone", async () => {
    setWidth(340);
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary()));
    vi.stubGlobal("fetch", fetchMock);
    const store = seededStore();
    renderBar(store);

    const form = screen.getByRole("form");
    expect(form).toHaveAttribute("data-layout-mode", "stacked-card");
    await user.type(bar(), "KB1VTR");
    expect(screen.queryByLabelText(/signal report/i)).not.toBeInTheDocument();
    expect(screen.queryByRole("radiogroup", { name: /staying/i })).not.toBeInTheDocument();
    await user.click(within(form).getByRole("button"));
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    expect(postBodies(fetchMock)[0]?.callsign).toBe("KB1VTR");
  });

  it("commits from the phone's Check in button even when Go to ranks first", async () => {
    setWidth(340);
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary()));
    vi.stubGlobal("fetch", fetchMock);
    const store = seededStore({ roster: [row(0x10, "W1AW")] });
    renderBar(store);

    await user.type(bar(), "W1AW");
    expect(options()[0]).toHaveAttribute("data-result-kind", "go-to");
    await user.click(within(screen.getByRole("form")).getByRole("button"));

    expect(store.getState().pending.size).toBe(1);
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    expect(postBodies(fetchMock)[0]?.callsign).toBe("W1AW");
  });

  it("puts the optional fields on the bar's line at the desktop breakpoint", async () => {
    setWidth(900);
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());
    expect(screen.getByRole("form")).toHaveAttribute("data-layout-mode", "row");
    await user.type(bar(), "KB1VTR");
    expect(screen.getByLabelText(/signal report/i)).toBeInTheDocument();
  });
});

// --- Lookup -----------------------------------------------------------------

describe("MagicBar lookup", () => {
  it("looks a callsign up after the pause with no extra key and shows the answer in the top option", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const answer = deferred<CheckInAutofill>();
    const lookup = vi.fn().mockReturnValue(answer.promise);
    // Long enough that the keystrokes land inside one pause.
    renderBar(seededStore(), { lookup, lookupDelayMs: 50 });

    await user.type(bar(), "KB1VTR");
    await waitFor(() => expect(lookup).toHaveBeenCalledWith("abc", "KB1VTR"));
    expect(lookup).toHaveBeenCalledTimes(1);
    expect(options()[0]).toHaveAttribute("data-lookup-state", "pending");

    await act(async () => answer.resolve(found("Joan Pelletier", "Wethersfield CT")));
    expect(options()[0]).toHaveAttribute("data-lookup-state", "found");
    expect(options()[0]).toHaveAccessibleName(expect.stringContaining("Joan Pelletier"));
  });

  it("tells a callbook miss from an unavailable lookup", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const lookup = vi.fn((_: string, callsign: string) =>
      Promise.resolve<CheckInAutofill>(
        callsign === "KB1VTR"
          ? NOT_FOUND
          : { name: null, location: null, outcome: "unavailable", source: null },
      ),
    );
    renderBar(seededStore(), { lookup });

    await user.type(bar(), "KB1VTR");
    await waitFor(() => expect(options()[0]).toHaveAttribute("data-lookup-state", "not-found"));
    await user.clear(bar());
    await user.type(bar(), "N1XYZ");
    await waitFor(() => expect(options()[0]).toHaveAttribute("data-lookup-state", "unavailable"));
  });

  it("reads a lookup that rejects as unavailable, not as still looking up", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore(), { lookup: () => Promise.reject(new Error("boom")) });

    await user.type(bar(), "KB1VTR");
    await waitFor(() => expect(options()[0]).toHaveAttribute("data-lookup-state", "unavailable"));
  });

  it("does not look up a partial callsign", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const lookup = vi.fn().mockResolvedValue(NOT_FOUND);
    renderBar(seededStore(), { lookup });

    await user.type(bar(), "W1");
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(lookup).not.toHaveBeenCalled();
  });

  it("drops an answer that arrives after the text changed to another callsign", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const answers = keyedAnswers();
    renderBar(seededStore(), { lookup: answers.lookup });

    await user.type(bar(), "W1AW");
    await waitFor(() => expect(answers.asked("W1AW")).toBe(true));
    await user.type(bar(), "X");
    await waitFor(() => expect(answers.asked("W1AWX")).toBe(true));

    await act(async () => answers.answer("W1AWX", NOT_FOUND));
    await act(async () => answers.answer("W1AW", found("Hiram Maxim", "Newington CT")));

    expect(options()[0]).toHaveAttribute("data-lookup-state", "not-found");
  });

  it("drops an answer that arrives after the text stopped being a callsign", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const answers = keyedAnswers();
    renderBar(seededStore(), { lookup: answers.lookup });

    await user.type(bar(), "W1AW");
    await waitFor(() => expect(answers.asked("W1AW")).toBe(true));
    await user.clear(bar());
    await user.type(bar(), "clo");
    await act(async () => answers.answer("W1AW", found("Hiram Maxim", "Newington CT")));

    expect(document.querySelector('[data-lookup-state="found"]')).toBeNull();
  });

  it("ignores a lookup that answers after Enter committed its callsign", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary()));
    vi.stubGlobal("fetch", fetchMock);
    const answer = deferred<CheckInAutofill>();
    renderBar(seededStore(), { lookup: () => answer.promise });

    await user.type(bar(), "W1AW");
    await user.keyboard("{Enter}");
    await act(async () => answer.resolve(found("Hiram Maxim", "Newington CT")));

    expect(postBodies(fetchMock)).toHaveLength(1);
    expect(Object.hasOwn(postBodies(fetchMock)[0] ?? {}, "name")).toBe(false);
    expect(bar()).toHaveValue("");
    expect(document.querySelector('[data-lookup-state="found"]')).toBeNull();
  });

  it("commits at once while a lookup never settles", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockReturnValue(new Promise(() => {}));
    vi.stubGlobal("fetch", fetchMock);
    const store = seededStore();
    renderBar(store, { lookup: () => new Promise(() => {}) });

    await user.type(bar(), "W1AW");
    await user.keyboard("{Enter}");

    expect(store.getState().pending.size).toBe(1);
    expect(postBodies(fetchMock)).toHaveLength(1);
  });

  it("sends the preview's name and location only when it answered for this exact callsign", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(201, summary())));
    vi.stubGlobal("fetch", fetchMock);
    const lookup = vi.fn((_: string, callsign: string) =>
      callsign === "KB1VTR"
        ? Promise.resolve(found("Joan Pelletier", "Wethersfield CT"))
        : new Promise<CheckInAutofill>(() => {}),
    );
    renderBar(seededStore(), { lookup });

    await user.type(bar(), "KB1VTR");
    await waitFor(() => expect(options()[0]).toHaveAttribute("data-lookup-state", "found"));
    await user.keyboard("{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    expect(postBodies(fetchMock)[0]).toMatchObject({
      callsign: "KB1VTR",
      name: "Joan Pelletier",
      location: "Wethersfield CT",
    });

    // KB1VTR is on the roster now (its pending row), so Check in is not on top.
    await user.type(bar(), "KB1VTR");
    await waitFor(() =>
      expect(document.querySelector('[data-result-kind="check-in"]')).toHaveAttribute(
        "data-lookup-state",
        "found",
      ),
    );
    await user.type(bar(), "X{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(2));
    const second = postBodies(fetchMock)[1] ?? {};
    expect(second.callsign).toBe("KB1VTRX");
    expect(Object.hasOwn(second, "name")).toBe(false);
    expect(Object.hasOwn(second, "location")).toBe(false);
  });

  it("keeps the lookup as a line under the bar once Tab closes the results", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore(), { lookup: () => Promise.resolve(found("Joan", "Wethersfield")) });

    await user.type(bar(), "KB1VTR");
    await waitFor(() => expect(options()[0]).toHaveAttribute("data-lookup-state", "found"));
    await user.tab();

    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
    expect(document.querySelector("[data-lookup-line]")).toHaveAttribute(
      "data-lookup-state",
      "found",
    );
  });
});

describe("MagicBar lookup source", () => {
  const SOURCES: readonly (EnrichmentSource | null)[] = ["qrz", "hamcall", "profile", "roster-memory", null];

  for (const source of SOURCES) {
    it(`ends a found answer from ${source ?? "no named source"} with that source's phrase`, async () => {
      const user = userEvent.setup();
      vi.stubGlobal("fetch", vi.fn());
      renderBar(seededStore(), {
        lookup: () => Promise.resolve({ name: "Joan", location: "Wethersfield", outcome: "found", source }),
      });

      await user.type(bar(), "KB1VTR");
      await waitFor(() => expect(options()[0]).toHaveAttribute("data-lookup-state", "found"));

      const name = options()[0]?.getAttribute("aria-label") ?? "";
      const expectedTail = source === null ? "Wethersfield" : `Wethersfield${LOOKUP_SOURCE_PHRASES[source]}`;
      expect(name.slice(-expectedTail.length)).toBe(expectedTail);
      // The line under the bar says the same.
      await user.tab();
      const line = document.querySelector("[data-lookup-line]")?.textContent ?? "";
      expect(line.slice(-expectedTail.length)).toBe(expectedTail);
    });
  }

  it("names each source differently, so a profile and an earlier check-in are told apart", () => {
    const phrases = Object.values(LOOKUP_SOURCE_PHRASES);
    expect(new Set(phrases).size).toBe(phrases.length);
    // An empty phrase would name no source and still pass the table above.
    expect(phrases.filter((phrase) => phrase.trim().length === 0)).toEqual([]);
    // One phrase per source the wire names, so no source falls through to nothing.
    const sources: readonly EnrichmentSource[] = ["qrz", "hamcall", "profile", "roster-memory"];
    expect(Object.keys(LOOKUP_SOURCE_PHRASES).sort()).toEqual([...sources].sort());
  });
});

// --- Commit -----------------------------------------------------------------

describe("MagicBar commit", () => {
  it("mints a clientEventId, adds a pending row and POSTs the callsign with that id", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const held = deferred<Response>();
    const fetchMock = vi.fn().mockReturnValue(held.promise);
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    await user.type(bar(), "K2ABC{Enter}");

    expect([...store.getState().pending.values()][0]).toMatchObject({
      clientEventId: uuid(0xc1),
      callsign: "K2ABC",
    });
    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(url).toBe("/api/net-sessions/abc/check-ins");
    expect(JSON.parse(init.body as string)).toEqual({
      callsign: "K2ABC",
      clientEventId: uuid(0xc1),
      staying: "staying-for-comments",
    });
    held.resolve(jsonResponse(201, summary()));
  });

  it("clears the bar and keeps focus in it before the POST settles", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const held = deferred<Response>();
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(held.promise));
    renderBar(store);

    await user.type(bar(), "K2ABC{Enter}");

    expect(bar()).toHaveValue("");
    expect(document.activeElement).toBe(bar());
    expect(store.getState().pending.size).toBe(1);
    held.resolve(jsonResponse(201, summary()));
  });

  it("commits a second callsign typed while the first POST is in flight", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const fetchMock = vi.fn().mockReturnValue(new Promise(() => {}));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    await user.type(bar(), "K2ABC{Enter}");
    await user.type(bar(), "W1AW{Enter}");
    await user.keyboard("{Enter}");

    const bodies = postBodies(fetchMock);
    expect(bodies.map((body) => body.callsign)).toEqual(["K2ABC", "W1AW"]);
    expect(bodies[0]?.clientEventId).not.toBe(bodies[1]?.clientEventId);
    expect(store.getState().pending.size).toBe(2);
  });

  it("removes a never-echoed pending row when the bounded timeout fires", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const clock = fakeClock();
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(jsonResponse(201, summary())));
    renderBar(store, { scheduleTimeout: clock.scheduleTimeout });

    await user.type(bar(), "K2ABC{Enter}");
    await waitFor(() => expect(clock.armed).toHaveLength(1));
    clock.fireAll();
    expect(store.getState().pending.size).toBe(0);
  });

  it("rolls back every still-pending commit when it unmounts", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const clock = fakeClock();
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(new Promise(() => {})));
    const { unmount } = renderBar(store, { scheduleTimeout: clock.scheduleTimeout });

    await user.type(bar(), "K2ABC{Enter}");
    unmount();
    expect(store.getState().pending.size).toBe(0);
    clock.fireAll();
    expect(store.getState().pending.size).toBe(0);
  });

  it("rolls back a failed POST, disarms its timer and names the callsign with the problem", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const clock = fakeClock();
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(jsonResponse(400, { type: "/errors/callsign-invalid", status: 400 })),
    );
    renderBar(store, { scheduleTimeout: clock.scheduleTimeout });

    await user.type(bar(), "K2ABC{Enter}");

    await waitFor(() => expect(store.getState().pending.size).toBe(0));
    expect(clock.armed).toHaveLength(0);
    expect(decision()).toHaveTextContent("K2ABC");
    expect(decision()).toHaveTextContent(messageForProblemType("/errors/callsign-invalid"));
  });

  it("prefers the server's problem detail over the slug-map fallback", async () => {
    const detail = "the field-naming answer the server sent";
    const user = userEvent.setup();
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        jsonResponse(400, { type: "/errors/callsign-invalid", status: 400, detail }),
      ),
    );
    renderBar(seededStore());

    await user.type(bar(), "K2ABC{Enter}");

    await waitFor(() => expect(decision()).toHaveTextContent(detail));
    expect(decision()).not.toHaveTextContent(messageForProblemType("/errors/callsign-invalid"));
  });

  it("keeps the map's copy when a precedence token echo comes back as the detail", async () => {
    const detail = "unrecognized precedence token: rutine";
    const user = userEvent.setup();
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        jsonResponse(400, { type: "/errors/precedence-invalid", status: 400, detail }),
      ),
    );
    renderBar(seededStore());

    await user.type(bar(), "K2ABC{Enter}");

    await waitFor(() =>
      expect(decision()).toHaveTextContent(messageForProblemType("/errors/precedence-invalid")),
    );
    expect(decision()).not.toHaveTextContent(detail);
  });

  it("restores a failed entry into an empty bar so Enter retries it", async () => {
    const user = userEvent.setup();
    const held = deferred<Response>();
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(held.promise));
    renderBar(seededStore());

    await user.type(bar(), "K2ABC");
    await user.tab();
    await user.keyboard("59");
    await user.click(screen.getByRole("radio", { name: /in ?& ?out/i }));
    await user.type(screen.getByLabelText(/relayed by/i), "W3REL");
    await user.click(bar());
    await user.keyboard("{Enter}");
    expect(bar()).toHaveValue("");

    await act(async () =>
      held.resolve(jsonResponse(409, { type: "/errors/session-closed", status: 409 })),
    );

    expect(bar()).toHaveValue("K2ABC");
    expect(screen.getByLabelText(/signal report/i)).toHaveValue("59");
    expect(screen.getByRole("radio", { name: /in ?& ?out/i })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(screen.getByLabelText(/relayed by/i)).toHaveValue("W3REL");
  });

  it("does not restore a failed entry while a chained stage is open", async () => {
    const user = userEvent.setup();
    const held = deferred<Response>();
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(held.promise));
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }));

    await user.type(bar(), "K2ABC{Enter}");
    await user.type(bar(), "set prec{Enter}");
    expect(chips()).toHaveLength(1);

    await act(async () =>
      held.resolve(jsonResponse(409, { type: "/errors/session-closed", status: 409 })),
    );

    expect(bar()).toHaveValue("");
    expect(chips()).toHaveLength(1);
    expect(decision()).toHaveTextContent("K2ABC");
  });

  it("restores a failed entry with its top option selected, whatever was arrowed meanwhile", async () => {
    const user = userEvent.setup();
    const held = deferred<Response>();
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(held.promise));
    const onGoTo = vi.fn();
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }), { onGoTo });

    // W1AW/P ranks Go to first and Check in second; ↓ commits the Check in.
    await user.type(bar(), "W1AW/P");
    await user.keyboard("{ArrowDown}{Enter}");
    expect(bar()).toHaveValue("");
    await user.keyboard("{ArrowDown}{ArrowDown}{Escape}");
    await act(async () =>
      held.resolve(jsonResponse(409, { type: "/errors/session-closed", status: 409 })),
    );
    expect(bar()).toHaveValue("W1AW/P");

    await user.keyboard("{Enter}");
    expect(onGoTo).toHaveBeenCalledWith(uuid(0x10));
  });

  it("reports but does not restore a failure once the operator has typed the next station", async () => {
    const user = userEvent.setup();
    const first = deferred<Response>();
    const fetchMock = vi
      .fn()
      .mockReturnValueOnce(first.promise)
      .mockReturnValue(new Promise(() => {}));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(seededStore());

    await user.type(bar(), "K2ABC{Enter}");
    await user.type(bar(), "W1AW{Enter}");
    await user.type(bar(), "N1XYZ");

    await act(async () =>
      first.resolve(jsonResponse(400, { type: "/errors/callsign-invalid", status: 400 })),
    );

    expect(bar()).toHaveValue("N1XYZ");
    expect(decision()).toHaveTextContent("K2ABC");
  });

  it("confirms the operator's own check-in on the decision status once its echo reconciles", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(jsonResponse(201, summary())));
    renderBar(store);

    await user.type(bar(), "K2ABC{Enter}");
    expect(decision()).not.toHaveTextContent("K2ABC");

    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x99), "K2ABC", uuid(0xc1))));

    expect(decision()).toHaveTextContent("K2ABC");
  });

  it("keeps a failure on the decision status past another station's echo until the next keystroke", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const first = deferred<Response>();
    // One Response per POST: a body can be read once.
    const fetchMock = vi
      .fn()
      .mockReturnValueOnce(first.promise)
      .mockImplementation(() => Promise.resolve(jsonResponse(201, summary())));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    await user.type(bar(), "K2ABC{Enter}");
    await user.type(bar(), "W1AW{Enter}");
    await user.type(bar(), "N1XYZ{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(3));
    await act(async () =>
      first.resolve(jsonResponse(400, { type: "/errors/callsign-invalid", status: 400 })),
    );
    expect(decision()).toHaveTextContent("K2ABC");

    // W1AW's success does not replace the standing failure.
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x98), "W1AW", uuid(0xc2))));
    expect(decision()).toHaveTextContent("K2ABC");
    expect(decision()).not.toHaveTextContent("W1AW");

    // A keystroke in the bar lifts the hold; the next confirmation shows.
    await user.type(bar(), "x");
    act(() => store.getState().applyEvent(checkinAdded(3, uuid(0x97), "N1XYZ", uuid(0xc3))));
    expect(decision()).toHaveTextContent("N1XYZ");
    expect(decision()).not.toHaveTextContent("K2ABC");
  });
});

// --- Catching up (held commits) ---------------------------------------------

describe("MagicBar while catching up", () => {
  it("clears and shows the row at once, and sends on the next live in Enter order", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    store.getState().setConnection("catching-up");
    const fetchMock = vi.fn().mockReturnValue(new Promise(() => {}));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    await user.type(bar(), "K2ABC{Enter}");
    await user.type(bar(), "W1AW{Enter}");

    expect(bar()).toHaveValue("");
    expect(store.getState().pending.size).toBe(2);
    expect(fetchMock).not.toHaveBeenCalled();

    act(() => store.getState().setConnection("live"));

    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(2));
    expect(postBodies(fetchMock).map((body) => body.callsign)).toEqual(["K2ABC", "W1AW"]);
  });

  it("loses no held commit across the socket's snapshot reset", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    store.getState().setConnection("catching-up");
    const fetchMock = vi.fn().mockReturnValue(new Promise(() => {}));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    await user.type(bar(), "K2ABC{Enter}");
    act(() => store.getState().resetFromSnapshot(summary({ latestSeq: 5 })));
    expect(store.getState().pending.size).toBe(0);

    act(() => store.getState().setConnection("live"));

    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    expect([...store.getState().pending.values()].map((entry) => entry.callsign)).toEqual([
      "K2ABC",
    ]);
  });

  it("drops a held commit, with its row, when the session leaves live", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    store.getState().setConnection("catching-up");
    const fetchMock = vi.fn().mockReturnValue(new Promise(() => {}));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    await user.type(bar(), "K2ABC{Enter}");
    act(() => store.getState().seedFromSnapshot(summary({ lifecycle: "closed", closedAt: "t" })));
    act(() => store.getState().setConnection("live"));

    expect(store.getState().pending.size).toBe(0);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("rolls back one in-flight and one held commit on unmount", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const clock = fakeClock();
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(new Promise(() => {})));
    const { unmount } = renderBar(store, { scheduleTimeout: clock.scheduleTimeout });

    await user.type(bar(), "K2ABC{Enter}");
    act(() => store.getState().setConnection("catching-up"));
    await user.type(bar(), "W1AW{Enter}");
    expect(store.getState().pending.size).toBe(2);

    unmount();
    expect(store.getState().pending.size).toBe(0);
    clock.fireAll();
    expect(store.getState().pending.size).toBe(0);
  });
});

// --- Optional fields --------------------------------------------------------

describe("MagicBar optional fields", () => {
  it("reaches Report › Staying › Way in › Relayed by by Tab while Check in is selected", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());

    await user.type(bar(), "KB1VTR");
    await user.tab();
    expect(document.activeElement).toBe(screen.getByLabelText(/signal report/i));
    await user.tab();
    expect(screen.getByRole("radiogroup", { name: /staying/i })).toContainElement(
      document.activeElement as HTMLElement,
    );
    await user.tab();
    expect(screen.getByRole("radiogroup", { name: /way in/i })).toContainElement(
      document.activeElement as HTMLElement,
    );
    await user.tab();
    expect(document.activeElement).toBe(screen.getByLabelText(/relayed by/i));
  });

  it("renders no fields for any other result, so Tab leaves the bar", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());

    await user.type(bar(), "clo");
    expect(screen.queryByLabelText(/signal report/i)).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/relayed by/i)).not.toBeInTheDocument();
    await user.tab();
    expect(screen.getByRole("form")).not.toContainElement(document.activeElement as HTMLElement);
  });

  it("commits on Enter from a field", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary()));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(seededStore());

    await user.type(bar(), "KB1VTR");
    await user.type(screen.getByLabelText(/relayed by/i), "W3REL{Enter}");

    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    expect(postBodies(fetchMock)[0]).toMatchObject({ callsign: "KB1VTR", relayedBy: "W3REL" });
  });

  it("commits on Enter from the Staying and Way in radios too", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary()));
    vi.stubGlobal("fetch", fetchMock);
    const store = seededStore();
    renderBar(store);

    await user.type(bar(), "KB1VTR");
    const inAndOut = within(screen.getByRole("radiogroup", { name: /staying/i })).getByRole(
      "radio",
      { name: /in & out/i },
    );
    inAndOut.focus();
    await user.keyboard("{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    expect(postBodies(fetchMock)[0]).toMatchObject({ callsign: "KB1VTR" });

    await user.type(bar(), "W1XYZ");
    const wayIn = within(screen.getByRole("radiogroup", { name: /way in/i })).getAllByRole(
      "radio",
    )[0] as HTMLElement;
    wayIn.focus();
    await user.keyboard("{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(2));
    expect(postBodies(fetchMock)[1]).toMatchObject({ callsign: "W1XYZ" });
  });

  it("shapes the report field from the net mode, with a numeric keypad only for a digits-only shape", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const { unmount } = renderBar(seededStore(), { mode: "cw" });
    await user.type(bar(), "KB1VTR");
    const cw = screen.getByLabelText(reportShapeForMode("cw").ariaHint);
    expect(cw).toHaveAttribute("placeholder", reportShapeForMode("cw").placeholder);
    expect(cw).toHaveAttribute("inputmode", "numeric");
    unmount();

    renderBar(seededStore(), { mode: "digital" });
    await user.type(bar(), "KB1VTR");
    // A signed dB report needs a minus, which a numeric keypad has no key for.
    const digital = screen.getByLabelText(reportShapeForMode("digital").ariaHint);
    expect(digital).toHaveAttribute("placeholder", reportShapeForMode("digital").placeholder);
    expect(digital).not.toHaveAttribute("inputmode");
  });

  it("offers no report to a Relay", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ viewerRole: "relay" }));

    await user.type(bar(), "KB1VTR");
    expect(screen.queryByLabelText(/signal report/i)).not.toBeInTheDocument();
    expect(screen.getByLabelText(/relayed by/i)).toBeInTheDocument();
  });

  it("commits the chosen staying and report through the pending row and the POST body", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const fetchMock = vi.fn().mockReturnValue(new Promise(() => {}));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store, { mode: "ssb" });

    await user.type(bar(), "K2ABC");
    await user.type(screen.getByLabelText(/signal report/i), "59");
    await user.click(screen.getByRole("radio", { name: /in ?& ?out/i }));
    await user.click(bar());
    await user.keyboard("{Enter}");

    expect([...store.getState().pending.values()][0]).toMatchObject({
      callsign: "K2ABC",
      signalReport: "59",
      staying: "in-and-out",
    });
    expect(postBodies(fetchMock)[0]).toEqual({
      callsign: "K2ABC",
      clientEventId: uuid(0xc1),
      signalReport: "59",
      staying: "in-and-out",
    });
  });

  it("defaults staying to Staying and sends a blank report as no key", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const fetchMock = vi.fn().mockReturnValue(new Promise(() => {}));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    await user.type(bar(), "K2ABC{Enter}");

    const entry = [...store.getState().pending.values()][0];
    expect(entry?.staying).toBe("staying-for-comments");
    expect(entry?.signalReport).toBeNull();
    expect(Object.hasOwn(postBodies(fetchMock)[0] ?? {}, "signalReport")).toBe(false);
  });

  it("resets report, staying, way in and relayed by after a commit", async () => {
    const user = userEvent.setup();
    const store = seededStore({ connections: [hfWay(), echolinkWay()] });
    store.getState().setViaStamp({ kind: "connection", connectionId: echolinkWay().id });
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(new Promise(() => {})));
    renderBar(store);

    await user.type(bar(), "K2ABC");
    await user.type(screen.getByLabelText(/signal report/i), "59");
    await user.click(screen.getByRole("radio", { name: /in ?& ?out/i }));
    await user.click(screen.getByRole("radio", { name: "HF — 14.230 MHz" }));
    await user.type(screen.getByLabelText(/relayed by/i), "W3REL");
    await user.click(bar());
    await user.keyboard("{Enter}");
    await user.type(bar(), "W1AW");

    expect(screen.getByLabelText(/signal report/i)).toHaveValue("");
    expect(screen.getByRole("radio", { name: /^staying$/i })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("radio", { name: "EchoLink — N1CCK-R" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(screen.getByLabelText(/relayed by/i)).toHaveValue("");
  });
});

// --- Way in (ported) ----------------------------------------------------------

describe("MagicBar — the way in it records", () => {
  const crossMode = { connections: [hfWay(), echolinkWay()] };

  async function commitAndReadBody(
    fetchMock: ReturnType<typeof vi.fn>,
    user: ReturnType<typeof userEvent.setup>,
    callsign = "N1CCK",
  ): Promise<Record<string, unknown>> {
    if ((bar() as HTMLInputElement).value === "") {
      await user.type(bar(), callsign);
    }
    await user.click(bar());
    await user.keyboard("{Enter}");
    await waitFor(() => expect(postBodies(fetchMock).length).toBeGreaterThan(0));
    return postBodies(fetchMock).at(-1) ?? {};
  }

  it("POSTs the stamp as `via` with the operator touching nothing", async () => {
    const user = userEvent.setup();
    const store = seededStore(crossMode);
    store.getState().setViaStamp({ kind: "connection", connectionId: echolinkWay().id });
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary(crossMode)));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    expect(await commitAndReadBody(fetchMock, user)).toMatchObject({
      callsign: "N1CCK",
      via: { kind: "connection", connectionId: echolinkWay().id },
    });
  });

  it("omits the `via` key entirely when no stamp was ever set", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary()));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(seededStore({ connections: [hfWay()] }));

    expect(Object.hasOwn(await commitAndReadBody(fetchMock, user), "via")).toBe(false);
  });

  it("preselects the stamp in the Way in field", async () => {
    const user = userEvent.setup();
    const store = seededStore(crossMode);
    store.getState().setViaStamp({ kind: "connection", connectionId: echolinkWay().id });
    vi.stubGlobal("fetch", vi.fn());
    renderBar(store);

    await user.type(bar(), "N1CCK");
    const group = screen.getByRole("radiogroup", { name: /way in/i });
    const checked = within(group)
      .getAllByRole("radio")
      .filter((radio) => radio.getAttribute("aria-checked") === "true")
      .map((radio) => radio.textContent);
    expect(checked).toEqual(["EchoLink — N1CCK-R"]);
  });

  it("overrides for one station and returns to the stamp on commit", async () => {
    const user = userEvent.setup();
    const store = seededStore(crossMode);
    store.getState().setViaStamp({ kind: "connection", connectionId: echolinkWay().id });
    const fetchMock = vi.fn().mockImplementation(() =>
      Promise.resolve(jsonResponse(201, summary(crossMode))),
    );
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    await user.type(bar(), "W1AW");
    await user.click(screen.getByRole("radio", { name: "HF — 14.230 MHz" }));
    expect(await commitAndReadBody(fetchMock, user)).toMatchObject({
      via: { kind: "connection", connectionId: hfWay().id },
    });
    expect(store.getState().viaStamp).toEqual({
      kind: "connection",
      connectionId: echolinkWay().id,
    });

    await user.type(bar(), "K2ABC{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(2));
    expect(postBodies(fetchMock)[1]).toMatchObject({
      callsign: "K2ABC",
      via: { kind: "connection", connectionId: echolinkWay().id },
    });
  });

  it("records a way in the owner never listed, and creates nothing", async () => {
    const user = userEvent.setup();
    const store = seededStore(crossMode);
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary(crossMode)));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    await user.type(bar(), "N1CCK");
    await user.click(screen.getByRole("radio", { name: /other/i }));
    await user.type(screen.getByRole("textbox", { name: /way in/i }), "Bob's hotspot");

    expect(await commitAndReadBody(fetchMock, user)).toMatchObject({
      via: { kind: "unlisted", text: "Bob's hotspot" },
    });
    expect(store.getState().session.connections).toHaveLength(2);
  });

  it("cannot POST more than MAX_VIA_CHARS of free text", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary(crossMode)));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(seededStore(crossMode));

    await user.type(bar(), "N1CCK");
    await user.click(screen.getByRole("radio", { name: /other/i }));
    await user.type(screen.getByRole("textbox", { name: /way in/i }), "x".repeat(80));

    const body = await commitAndReadBody(fetchMock, user);
    expect(body.via).toEqual({ kind: "unlisted", text: "x".repeat(MAX_VIA_CHARS) });
  });

  it("ships no `via` key for blank free text, rather than losing the station", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary(crossMode)));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(seededStore(crossMode));

    await user.type(bar(), "N1CCK");
    await user.click(screen.getByRole("radio", { name: /other/i }));
    await user.type(screen.getByRole("textbox", { name: /way in/i }), "   ");

    expect(Object.hasOwn(await commitAndReadBody(fetchMock, user), "via")).toBe(false);
  });

  it("does not POST a stamp the session's connections no longer resolve", async () => {
    const user = userEvent.setup();
    const store = seededStore(crossMode);
    store.getState().setViaStamp({ kind: "connection", connectionId: uuid(0xff) });
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(201, summary(crossMode)));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);

    expect(Object.hasOwn(await commitAndReadBody(fetchMock, user), "via")).toBe(false);
  });

  it("surfaces the server's refusal of a `via` and rolls the row back", async () => {
    const user = userEvent.setup();
    const store = seededStore(crossMode);
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(jsonResponse(400, { type: "/errors/via-invalid", status: 400 })),
    );
    renderBar(store);

    await user.type(bar(), "N1CCK{Enter}");

    await waitFor(() =>
      expect(decision()).toHaveTextContent(messageForProblemType("/errors/via-invalid")),
    );
    expect(store.getState().pending.size).toBe(0);
  });

  it("paints the optimistic row with the way in before the echo", async () => {
    const user = userEvent.setup();
    const store = seededStore(crossMode);
    store.getState().setViaStamp({ kind: "connection", connectionId: echolinkWay().id });
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(new Promise(() => {})));
    renderBar(store);

    await user.type(bar(), "N1CCK{Enter}");

    const [pendingRow] = selectRoster(store.getState()).filter((entry) => entry.optimistic);
    expect(pendingRow?.viaLabel).toBe("EchoLink — N1CCK-R");
  });
});

// --- Relaying station (ported) ------------------------------------------------

describe("MagicBar — the relaying station", () => {
  async function commitWith(relayed: string) {
    const user = userEvent.setup();
    const store = seededStore();
    const fetchMock = vi.fn().mockImplementation(() =>
      Promise.resolve(jsonResponse(201, summary())),
    );
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);
    await user.type(bar(), "K9XYZ");
    if (relayed !== "") {
      await user.type(screen.getByLabelText(/relayed by/i), relayed);
    }
    await user.click(bar());
    await user.keyboard("{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    return { store, body: postBodies(fetchMock)[0] ?? {}, user };
  }

  it("POSTs the typed relaying station and upper-cases it on the pending row", async () => {
    const { store, body } = await commitWith("w3rel");
    expect(body.relayedBy).toBe("w3rel");
    const [pendingRow] = selectRoster(store.getState()).filter((entry) => entry.optimistic);
    expect(pendingRow?.relayedBy).toBe("W3REL");
  });

  it("omits the `relayedBy` key when nothing was typed", async () => {
    const { body } = await commitWith("");
    expect(Object.hasOwn(body, "relayedBy")).toBe(false);
  });

  it("clears the relaying station after a commit", async () => {
    const { user } = await commitWith("W3REL");
    await user.type(bar(), "N1XYZ");
    expect(screen.getByLabelText(/relayed by/i)).toHaveValue("");
  });
});

// --- Ranking in the bar -------------------------------------------------------

describe("MagicBar ranking", () => {
  it("ranks Go to above Check in for a callsign on the roster, and says whether it waits", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(
      seededStore({
        roster: [row(0x10, "W1AW"), row(0x11, "K2ABC", { worked: true, outcome: "worked" })],
      }),
    );

    await user.type(bar(), "W1AW/P");
    expect(options().map((o) => o.getAttribute("data-result-kind")).slice(0, 2)).toEqual([
      "go-to",
      "check-in",
    ]);
    expect(options()[0]).toHaveAttribute("data-station-state", "waiting");

    await user.clear(bar());
    await user.type(bar(), "K2ABC");
    expect(options()[0]).toHaveAttribute("data-station-state", "worked");
  });

  it("matches a pending row as a station on the roster", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    store.getState().addPending("pending-1", "w1aw/p");
    vi.stubGlobal("fetch", vi.fn());
    renderBar(store);

    await user.type(bar(), "W1AW");
    expect(options()[0]).toHaveAttribute("data-result-kind", "go-to");
    expect(options()[0]).toHaveAttribute("data-station-key", "pending-1");
  });

  it("does not reorder while the selection is off the top, and merges an arrival on the next keystroke", async () => {
    const user = userEvent.setup();
    const store = seededStore({ roster: [row(0x10, "W1AW"), row(0x11, "W1AX")] });
    vi.stubGlobal("fetch", vi.fn());
    renderBar(store);

    await user.type(bar(), "w1");
    await user.keyboard("{ArrowDown}");
    const before = options().map((o) => o.getAttribute("data-station-key"));
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);

    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x12), "W1AA", uuid(0xee))));

    expect(options().map((o) => o.getAttribute("data-station-key"))).toEqual(before);
    await user.type(bar(), "a");
    expect(options().map((o) => o.getAttribute("data-station-key"))).toContain(uuid(0x12));
  });

  it("updates the Check in option's lookup state in place while the selection is off the top", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const answer = deferred<CheckInAutofill>();
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }), {
      lookup: () => answer.promise,
    });

    await user.type(bar(), "W1AW");
    await user.keyboard("{ArrowDown}");
    expect(options()[1]).toHaveAttribute("data-result-kind", "check-in");
    expect(options()[1]).toHaveAttribute("data-lookup-state", "pending");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);

    await act(async () => answer.resolve(found("Joan", "Wethersfield")));

    expect(options().map((o) => o.getAttribute("data-result-kind")).slice(0, 2)).toEqual([
      "go-to",
      "check-in",
    ]);
    expect(options()[1]).toHaveAttribute("data-lookup-state", "found");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);
  });

  it("caps the results and says how many more there are, outside the listbox", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(
      seededStore({
        roster: Array.from({ length: 8 }, (_, i) => row(0x20 + i, `W1A${String.fromCharCode(65 + i)}`)),
      }),
    );

    await user.type(bar(), "w1");
    expect(options()).toHaveLength(6);
    const more = document.querySelector("[data-results-more]");
    expect(more).toHaveAttribute("data-count", "2");
    expect(screen.getByRole("listbox")).not.toContainElement(more as HTMLElement);
  });

  it("shows a no-match line that is not an option, at the top level and in a stage", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }));

    await user.type(bar(), "xyzzy");
    expect(options()).toHaveLength(0);
    expect(document.querySelector("[data-no-match]")).not.toBeNull();

    await user.clear(bar());
    await user.type(bar(), "set prec{Enter}w9");
    expect(options()).toHaveLength(0);
    expect(document.querySelector("[data-no-match]")).not.toBeNull();
  });

  it("names the role the actions are scoped to in the footer", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ viewerRole: "logger" }));

    await user.type(bar(), "a");
    expect(document.querySelector("[data-results-footer]")).toHaveAttribute(
      "data-viewer-role",
      "logger",
    );
  });

  it("lists the role's actions before any is run, then the recent ones first", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    renderBar(seededStore(), { api: api.asApi });

    await user.click(bar());
    await user.keyboard("{ArrowDown}");
    expect(within(screen.getByRole("listbox")).getAllByRole("group")[0]).toHaveAttribute(
      "data-group",
      "actions",
    );
    expect(options()[0]).toHaveAttribute("data-action-id", "take-check-ins-on");

    await user.type(bar(), "reorder{Enter}");
    await waitFor(() => expect(api.reorderRoster).toHaveBeenCalled());
    await user.keyboard("{ArrowDown}");
    expect(within(screen.getByRole("listbox")).getAllByRole("group")[0]).toHaveAttribute(
      "data-group",
      "recent",
    );
    expect(options()[0]).toHaveAttribute("data-action-id", "reorder-by-precedence");
  });

  it("opens with ↓ and moves the selection with ↑ ↓", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());

    await user.click(bar());
    expect(bar()).toHaveAttribute("aria-expanded", "false");
    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);
    await user.keyboard("{ArrowUp}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
  });
});

// --- Role sets ------------------------------------------------------------------

describe("MagicBar role-scoped actions", () => {
  async function listedActionIds(role: SessionSummaryBody["viewerRole"], extra: Partial<SessionSummaryBody> = {}) {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const view = renderBar(seededStore({ viewerRole: role, ...extra }));
    await user.click(bar());
    await user.keyboard("{ArrowDown}");
    const listed = options().map((o) => o.getAttribute("data-action-id"));
    view.unmount();
    return listed;
  }

  it("lists exactly the Relay's, Logger's and NCS's actions", async () => {
    expect(await listedActionIds("relay")).toEqual(["take-check-ins-on"]);
    expect(await listedActionIds("logger")).toEqual([
      "take-check-ins-on",
      "set-precedence",
      "add-traffic",
      "correct-field",
      "remove-check-in",
      "net-note",
    ]);
    expect(await listedActionIds("net-control")).toEqual([
      "take-check-ins-on",
      "set-precedence",
      "add-traffic",
      "correct-field",
      "remove-check-in",
      "change-frequency",
    ]);
  });

  it("lists while stalled only what a stalled net takes: Take control, Close net…, the role changes", async () => {
    expect(await listedActionIds("owner", { controlState: "stalled" })).toEqual([
      "take-control",
      "close-net",
      "grant-role",
      "revoke-role",
    ]);
    expect(await listedActionIds("relay", { controlState: "stalled" })).toEqual([]);
  });
});

// --- Go to ----------------------------------------------------------------------

describe("MagicBar Go to", () => {
  it("hands the first matching row's key to the console", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const onGoTo = vi.fn();
    renderBar(seededStore({ roster: [row(0x10, "W1AW"), row(0x11, "W1AW")] }), { onGoTo });

    await user.type(bar(), "W1AW{Enter}");
    expect(onGoTo).toHaveBeenCalledWith(uuid(0x10));
  });
});

// --- Chained actions --------------------------------------------------------------

describe("MagicBar chained actions", () => {
  it("chains Set precedence › station › value into one call and reports it", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }), { api: api.asApi });

    await user.type(bar(), "set prec{Enter}");
    expect(chips()).toHaveLength(1);
    await user.type(bar(), "w1aw{Enter}");
    expect(chips()).toHaveLength(2);
    await user.type(bar(), "pri{Enter}");

    await waitFor(() =>
      expect(api.updateCheckIn).toHaveBeenCalledWith("abc", uuid(0x10), {
        callsign: "W1AW",
        precedence: "priority",
        expectedVersion: 3,
      }),
    );
    await waitFor(() => expect(decision()).toHaveTextContent("W1AW"));
    expect(chips()).toHaveLength(0);
  });

  it("opens a chain on its first option however far the action was arrowed to", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ roster: [row(0x10, "W1AW"), row(0x11, "K2ABC")] }));

    // Both matches chain (Remove check-in…, Remove station…).
    await user.type(bar(), "remove");
    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);
    await user.keyboard("{Enter}");

    expect(chips()).toHaveLength(1);
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
  });

  it("steps back to the previous stage on its first option, whatever the dropped stage had chosen", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    renderBar(seededStore({ roster: [row(0x10, "W1AW"), row(0x11, "K2ABC"), row(0x12, "N1XYZ")] }), {
      api: api.asApi,
    });

    await user.type(bar(), "set prec{Enter}");
    const top = options()[0]?.getAttribute("aria-label");
    await user.keyboard("{Enter}");
    await user.keyboard("{ArrowDown}{ArrowDown}{Escape}{Escape}");
    expect(chips()).toHaveLength(1);
    await user.keyboard("{Enter}{Enter}");

    await waitFor(() => expect(api.updateCheckIn).toHaveBeenCalledTimes(1));
    expect(api.updateCheckIn.mock.calls[0]?.[2]).toMatchObject({ callsign: top });
  });

  it("opens each next stage on its first option however far the last was arrowed to", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ roster: [row(0x10, "W1AW"), row(0x11, "K2ABC")] }));

    await user.type(bar(), "set prec{Enter}");
    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);
    await user.keyboard("{Enter}");

    expect(chips()).toHaveLength(2);
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
  });

  it("closes the results first, then drops one stage per Esc, then keeps the text", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }));

    await user.type(bar(), "set prec{Enter}w1aw{Enter}");
    expect(chips()).toHaveLength(2);
    expect(bar()).toHaveAttribute("aria-expanded", "true");
    await user.keyboard("{Escape}");
    expect(chips()).toHaveLength(2);
    expect(bar()).toHaveAttribute("aria-expanded", "false");
    await user.keyboard("{Escape}");
    expect(chips()).toHaveLength(1);
    await user.keyboard("{Escape}");
    expect(chips()).toHaveLength(0);

    await user.type(bar(), "clo");
    await user.keyboard("{Escape}");
    expect(bar()).toHaveAttribute("aria-expanded", "false");
    await user.keyboard("{Escape}");
    expect(document.activeElement).toBe(bar());
    expect(bar()).toHaveValue("clo");
  });

  it("does not act on a station another operator is editing, and says who is", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const store = seededStore({ roster: [row(0x10, "W1AW")] });
    store.getState().applyLock({
      checkInId: uuid(0x10),
      holderCallsign: "KC1ABC",
      expiresAt: new Date(Date.now() + 60_000).toISOString(),
    });
    renderBar(store, { api: api.asApi });

    await user.type(bar(), "set prec{Enter}w1aw{Enter}");

    expect(chips()).toHaveLength(1);
    expect(decision()).toHaveTextContent("KC1ABC");
    expect(api.updateCheckIn).not.toHaveBeenCalled();
  });

  it("puts a refusal on the decision status and changes nothing locally", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    api.updateCheckIn.mockRejectedValue(
      new ProblemError({ type: "/errors/stale-version", status: 409 }),
    );
    const store = seededStore({ roster: [row(0x10, "W1AW")] });
    const before = store.getState().session;
    renderBar(store, { api: api.asApi });

    await user.type(bar(), "set prec{Enter}w1aw{Enter}emer{Enter}");

    await waitFor(() =>
      expect(decision()).toHaveTextContent(messageForProblemType("/errors/stale-version")),
    );
    expect(store.getState().session).toBe(before);
  });

  it("ignores a held Enter's auto-repeat, so a chain is never walked by one key", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }), { api: api.asApi });

    await user.type(bar(), "remove check");
    fireEvent.keyDown(bar(), { key: "Enter", repeat: true });
    expect(chips()).toHaveLength(0);

    await user.keyboard("{Enter}");
    expect(chips()).toHaveLength(1);
    await user.type(bar(), "w1aw");
    fireEvent.keyDown(bar(), { key: "Enter", repeat: true });
    expect(chips()).toHaveLength(1);
    expect(api.removeCheckIn).not.toHaveBeenCalled();
  });

  it("keeps a finished chain in place while the previous action is still being sent", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const first = deferred<SessionSummaryBody>();
    api.updateCheckIn.mockReturnValueOnce(first.promise);
    renderBar(seededStore({ roster: [row(0x10, "W1AW"), row(0x11, "K2ABC")] }), {
      api: api.asApi,
    });

    await user.type(bar(), "set prec{Enter}w1aw{Enter}pri{Enter}");
    expect(api.updateCheckIn).toHaveBeenCalledTimes(1);
    await user.type(bar(), "set prec{Enter}k2abc{Enter}rou{Enter}");

    // The second run waits; its chips stay so the operator loses nothing.
    expect(api.updateCheckIn).toHaveBeenCalledTimes(1);
    expect(chips()).toHaveLength(2);
    await act(async () => first.resolve(summary()));
    expect(bar()).toHaveValue("rou");
    await user.keyboard("{Enter}");
    await waitFor(() => expect(api.updateCheckIn).toHaveBeenCalledTimes(2));
    expect(api.updateCheckIn.mock.calls[1]?.[1]).toBe(uuid(0x11));
    expect(chips()).toHaveLength(0);
  });

  it("asks before closing the net, then closes it", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    renderBar(seededStore(), { api: api.asApi });

    await user.type(bar(), "close net{Enter}");
    const dialog = screen.getByRole("alertdialog");
    expect(api.closeSession).not.toHaveBeenCalled();
    await user.click(within(dialog).getByRole("button", { name: /close net/i }));

    await waitFor(() => expect(api.closeSession).toHaveBeenCalledWith("abc"));
  });

  it("commits nothing while the close-net question stands, and Esc in the bar withdraws it", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    const api = fakeApi();
    const store = seededStore();
    renderBar(store, { api: api.asApi });

    await user.type(bar(), "close net{Enter}");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    await user.click(bar());
    await user.type(bar(), "KB1VTR{Enter}");
    expect(store.getState().pending.size).toBe(0);
    expect(fetchMock).not.toHaveBeenCalled();

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(api.closeSession).not.toHaveBeenCalled();
    expect(bar()).toHaveValue("KB1VTR");
  });

  it("opens the detail modal at the chosen field for Correct a field…", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const onCorrectField = vi.fn();
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }), { onCorrectField });

    await user.type(bar(), "correct{Enter}w1aw{Enter}grid{Enter}");
    expect(onCorrectField).toHaveBeenCalledWith(uuid(0x10), "grid");
  });

  it("loads the current grants for Revoke role…", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const loadGrants = vi.fn().mockResolvedValue([
      { accountId: uuid(0x51), callsign: "KC1LOG", role: "logger", grantedBy: null, grantedAt: "t" },
    ]);
    renderBar(seededStore(), { api: api.asApi, loadGrants });

    await user.type(bar(), "revoke{Enter}");
    await waitFor(() => expect(options()).toHaveLength(1));
    await user.keyboard("{Enter}");

    await waitFor(() => expect(api.revokeRole).toHaveBeenCalledWith("abc", uuid(0x51)));
  });

  it("reloads the grants after a refused revoke, so a stale grant is not offered again", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    api.revokeRole.mockRejectedValue(new ProblemError({ type: "/errors/role-grant-not-found", status: 404 }));
    const loadGrants = vi.fn().mockResolvedValue([
      { accountId: uuid(0x51), callsign: "KC1LOG", role: "logger", grantedBy: null, grantedAt: "t" },
    ]);
    renderBar(seededStore(), { api: api.asApi, loadGrants });
    await user.type(bar(), "revoke{Enter}");
    await waitFor(() => expect(options()).toHaveLength(1));
    await user.keyboard("{Enter}");
    await waitFor(() => expect(api.revokeRole).toHaveBeenCalledTimes(1));

    await user.type(bar(), "revoke{Enter}");
    await waitFor(() => expect(loadGrants).toHaveBeenCalledTimes(2));
  });
});

// --- Live regions -----------------------------------------------------------------

describe("MagicBar live regions", () => {
  const LIVE = (el: Element): boolean =>
    el.hasAttribute("aria-live") ||
    ["status", "alert", "log"].includes(el.getAttribute("role") ?? "");

  function liveAncestorOrSelf(el: Element | null): Element | null {
    for (let node = el; node !== null; node = node.parentElement) {
      if (LIVE(node)) {
        return node;
      }
    }
    return null;
  }

  it("keeps the combobox, its popup, every option and the lookup line out of any live region", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }), {
      lookup: () => Promise.resolve(found("Joan", "Wethersfield")),
    });

    await user.type(bar(), "KB1VTR");
    await waitFor(() => expect(options()[0]).toHaveAttribute("data-lookup-state", "found"));
    for (const el of [bar(), screen.getByRole("listbox"), ...options()]) {
      expect(liveAncestorOrSelf(el)).toBeNull();
    }
    await user.tab();
    expect(liveAncestorOrSelf(document.querySelector("[data-lookup-line]"))).toBeNull();
  });

  it("has its decision status at mount, as a status region", () => {
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());
    expect(decision()).toHaveAttribute("role", "status");
  });
});

// --- Keys ---------------------------------------------------------------------------

describe("MagicBar keys", () => {
  it("focuses the bar on / and on n from elsewhere", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());
    const outside = screen.getByRole("button", { name: "elsewhere" });

    outside.focus();
    await user.keyboard("/");
    expect(document.activeElement).toBe(bar());
    expect(bar()).toHaveValue("");

    outside.focus();
    await user.keyboard("n");
    expect(document.activeElement).toBe(bar());
    expect(bar()).toHaveValue("");
  });

  it("leaves / and n to an editable field", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());

    await user.type(bar(), "KB1VTR");
    const report = screen.getByLabelText(/signal report/i);
    await user.click(report);
    await user.keyboard("/n");
    expect(document.activeElement).toBe(report);
    expect(report).toHaveValue("/n");
  });

  it("ignores modifier chords", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());
    const outside = screen.getByRole("button", { name: "elsewhere" });

    outside.focus();
    await user.keyboard("{Control>}n{/Control}");
    await user.keyboard("{Alt>}/{/Alt}");
    expect(document.activeElement).toBe(outside);
  });

  it("leaves / and n alone while a dialog holds focus", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const store = seededStore();
    render(
      <div>
        <MagicBar sessionId="abc" store={store} lookup={() => Promise.resolve(NOT_FOUND)} />
        <div role="dialog" aria-label="Editing">
          <button type="button">Save</button>
        </div>
        <div role="alertdialog" aria-label="Sure?">
          <button type="button">Cancel</button>
        </div>
      </div>,
    );

    const save = screen.getByRole("button", { name: "Save" });
    save.focus();
    await user.keyboard("n/");
    expect(document.activeElement).toBe(save);

    const cancel = screen.getByRole("button", { name: "Cancel" });
    cancel.focus();
    await user.keyboard("n/");
    expect(document.activeElement).toBe(cancel);
  });

  it("is off when the viewer turned keyboard shortcuts off", async () => {
    window.localStorage.setItem("netroll.keyboardShortcuts", "off");
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());
    const outside = screen.getByRole("button", { name: "elsewhere" });

    outside.focus();
    await user.keyboard("/n");
    expect(document.activeElement).toBe(outside);
  });
});

describe("MagicBar — an empty bar runs only what was chosen", () => {
  async function barWithRecent() {
    const user = userEvent.setup();
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    const api = fakeApi();
    renderBar(seededStore(), { api: api.asApi });
    await user.type(bar(), "sink worked{Enter}");
    await waitFor(() => expect(api.setRosterOrderMode).toHaveBeenCalledTimes(1));
    await user.type(bar(), "reorder{Enter}");
    await waitFor(() => expect(api.reorderRoster).toHaveBeenCalledTimes(1));
    expect(bar()).toHaveValue("");
    return { user, api, fetchMock };
  }

  function expectNothingSelected(): void {
    expect(bar()).not.toHaveAttribute("aria-activedescendant");
    for (const option of options()) {
      expect(option).not.toHaveAttribute("aria-selected", "true");
    }
    // No option draws differently from the rest (the active style is inline).
    expect(new Set(options().map((option) => option.getAttribute("style"))).size).toBeLessThanOrEqual(1);
  }

  it("runs nothing on Enter with the results closed", async () => {
    const { user, api, fetchMock } = await barWithRecent();
    await user.click(bar());
    expect(bar()).toHaveAttribute("aria-expanded", "false");

    const status = decision().textContent;
    expect(status).not.toBe("");
    await user.keyboard("{Enter}");

    expect(api.reorderRoster).toHaveBeenCalledTimes(1);
    expect(chips()).toHaveLength(0);
    expect(fetchMock).not.toHaveBeenCalled();
    expect(bar()).toHaveAttribute("aria-expanded", "false");
    expect(decision().textContent).toBe(status);
  });

  it("runs nothing on Enter with the results open and nothing chosen", async () => {
    const { user, api, fetchMock } = await barWithRecent();
    await user.type(bar(), "x{Backspace}");
    expect(bar()).toHaveAttribute("aria-expanded", "true");
    expect(options()[0]).toHaveAttribute("data-action-id", "reorder-by-precedence");

    const status = decision().textContent;
    const recent = options().map((option) => option.getAttribute("data-action-id"));
    await user.keyboard("{Enter}");

    expect(api.reorderRoster).toHaveBeenCalledTimes(1);
    expect(chips()).toHaveLength(0);
    expect(fetchMock).not.toHaveBeenCalled();
    expect(bar()).toHaveAttribute("aria-expanded", "true");
    expect(decision().textContent).toBe(status);
    expect(options().map((option) => option.getAttribute("data-action-id"))).toEqual(recent);
  });

  it("selects no option until ↓ chooses the first, which Enter then runs once", async () => {
    const { user, api } = await barWithRecent();
    await user.type(bar(), "x{Backspace}");
    expect(options().length).toBeGreaterThan(1);
    expectNothingSelected();

    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
    expect(options()[0]).toHaveAttribute("aria-selected", "true");
    expect(options()[0]?.getAttribute("style")).not.toBe(options()[1]?.getAttribute("style"));
    await user.keyboard("{Enter}");
    await waitFor(() => expect(api.reorderRoster).toHaveBeenCalledTimes(2));

    await user.keyboard("{Enter}");
    expect(api.reorderRoster).toHaveBeenCalledTimes(2);
  });

  it("forgets the choice when the text is typed and erased", async () => {
    const { user } = await barWithRecent();
    await user.click(bar());
    await user.keyboard("{ArrowDown}{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);

    await user.type(bar(), "r{Backspace}");

    expect(bar()).toHaveAttribute("aria-expanded", "true");
    expectNothingSelected();
  });

  it("forgets the choice when a check-in empties the bar", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(jsonResponse(201, summary())));
    const api = fakeApi();
    // The action's summary folds into the store; it must keep W1AW on the roster.
    api.reorderRoster.mockResolvedValue(summary({ roster: [row(0x10, "W1AW")] }));
    const store = seededStore({ roster: [row(0x10, "W1AW")] });
    renderBar(store, { api: api.asApi });
    await user.type(bar(), "reorder{Enter}");
    await waitFor(() => expect(api.reorderRoster).toHaveBeenCalledTimes(1));

    // W1AW/P ranks Go to first; ↓ chooses its Check in.
    await user.type(bar(), "W1AW/P");
    await user.keyboard("{ArrowDown}");
    expect(options()[1]).toHaveAttribute("data-result-kind", "check-in");
    await user.keyboard("{Enter}");
    expect(selectRoster(store.getState()).filter((entry) => entry.optimistic)).toHaveLength(1);
    expect(bar()).toHaveValue("");

    await user.keyboard("{Enter}");
    expect(api.reorderRoster).toHaveBeenCalledTimes(1);
    expect(chips()).toHaveLength(0);
  });

  it("runs nothing on Enter when only spaces are typed", async () => {
    const { user, api, fetchMock } = await barWithRecent();
    await user.type(bar(), "  ");
    expectNothingSelected();
    await user.keyboard("{Enter}");
    expect(api.reorderRoster).toHaveBeenCalledTimes(1);
    expect(api.setRosterOrderMode).toHaveBeenCalledTimes(1);
    expect(chips()).toHaveLength(0);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("runs the option that is clicked, with nothing chosen", async () => {
    const { user, api } = await barWithRecent();
    await user.type(bar(), "x{Backspace}");
    expectNothingSelected();
    await user.click(options()[1] as HTMLElement);
    await waitFor(() => expect(api.setRosterOrderMode).toHaveBeenCalledTimes(2));
    expect(api.reorderRoster).toHaveBeenCalledTimes(1);
  });

  it("forgets the choice when a Go to empties the bar", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    api.reorderRoster.mockResolvedValue(summary({ roster: [row(0x10, "W1AW")] }));
    const onGoTo = vi.fn();
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }), { api: api.asApi, onGoTo });
    await user.type(bar(), "reorder{Enter}");
    await waitFor(() => expect(api.reorderRoster).toHaveBeenCalledTimes(1));

    await user.type(bar(), "W1AW");
    await user.keyboard("{ArrowDown}{ArrowUp}");
    expect(options()[0]).toHaveAttribute("data-result-kind", "go-to");
    await user.keyboard("{Enter}");
    expect(onGoTo).toHaveBeenCalledTimes(1);
    expect(bar()).toHaveValue("");

    await user.keyboard("{Enter}");
    expect(api.reorderRoster).toHaveBeenCalledTimes(1);
    expect(onGoTo).toHaveBeenCalledTimes(1);
    expect(chips()).toHaveLength(0);
  });

  it("forgets the choice when a finished chain empties the bar", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const setWorking = vi.fn();
    renderBar(
      seededStore({ workingCheckInId: uuid(0x10), roster: [row(0x10, "W1AW"), row(0x11, "K2ABC"), row(0x12, "N1XYZ")] }),
      { setWorking },
    );
    await user.type(bar(), "set working{Enter}");
    await user.keyboard("{ArrowDown}{Enter}");
    expect(setWorking).toHaveBeenCalledTimes(1);
    expect(chips()).toHaveLength(0);
    expect(bar()).toHaveValue("");

    await user.keyboard("{Enter}");
    expect(chips()).toHaveLength(0);
    expect(setWorking).toHaveBeenCalledTimes(1);
  });

  it("chooses the first option on ↑ with nothing chosen, which Enter then runs", async () => {
    const { user, api } = await barWithRecent();
    await user.type(bar(), "x{Backspace}");
    expectNothingSelected();

    await user.keyboard("{ArrowUp}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
    await user.keyboard("{ArrowUp}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
    await user.keyboard("{Enter}");
    // Reorder ran last, so it heads Recent.
    await waitFor(() => expect(api.reorderRoster).toHaveBeenCalledTimes(2));
    expect(api.setRosterOrderMode).toHaveBeenCalledTimes(1);
  });

  it("forgets the choice when Esc closes the results", async () => {
    const { user, api, fetchMock } = await barWithRecent();
    await user.click(bar());
    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);

    await user.keyboard("{Escape}{Enter}");

    expect(api.setRosterOrderMode).toHaveBeenCalledTimes(1);
    expect(api.reorderRoster).toHaveBeenCalledTimes(1);
    expect(chips()).toHaveLength(0);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("forgets the choice when focus leaves the bar and comes back", async () => {
    const { user, api } = await barWithRecent();
    await user.click(bar());
    await user.keyboard("{ArrowDown}");
    await user.click(screen.getByRole("button", { name: "elsewhere" }));
    await user.click(bar());

    await user.keyboard("{Enter}");

    expect(api.setRosterOrderMode).toHaveBeenCalledTimes(1);
    expect(api.reorderRoster).toHaveBeenCalledTimes(1);
  });

  it("still selects the top option while text is typed", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());

    await user.type(bar(), "reo");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
  });
});

describe("MagicBar — closed results run only the top option", () => {
  async function secondOfTwoChosen() {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const onGoTo = vi.fn();
    renderBar(seededStore({ roster: [row(0x10, "W1AW"), row(0x11, "K1ABC")] }), { onGoTo });
    await user.type(bar(), "1");
    const keys = options().map((option) => option.getAttribute("data-station-key"));
    expect(keys).toEqual([expect.any(String), expect.any(String)]);
    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);
    return { user, onGoTo, top: keys[0], second: keys[1] };
  }

  it("runs the arrowed-to option while the results are open", async () => {
    const { user, onGoTo, second } = await secondOfTwoChosen();
    await user.keyboard("{Enter}");
    expect(onGoTo).toHaveBeenCalledWith(second);
  });

  it("runs the top option after Esc closed the results on a lower one", async () => {
    const { user, onGoTo, top } = await secondOfTwoChosen();
    await user.keyboard("{Escape}");
    expect(bar()).toHaveAttribute("aria-expanded", "false");
    expect(bar()).toHaveValue("1");

    await user.keyboard("{Enter}");

    expect(onGoTo).toHaveBeenCalledTimes(1);
    expect(onGoTo).toHaveBeenCalledWith(top);
  });

  it("runs the top option after focus left the bar on a lower one and came back", async () => {
    const { user, onGoTo, top } = await secondOfTwoChosen();
    await user.click(screen.getByRole("button", { name: "elsewhere" }));
    await user.click(bar());
    expect(bar()).toHaveValue("1");

    await user.keyboard("{Enter}");

    expect(onGoTo).toHaveBeenCalledTimes(1);
    expect(onGoTo).toHaveBeenCalledWith(top);
  });

  it("runs the top option after focus left the bar for no element and came back", async () => {
    const { user, onGoTo, top } = await secondOfTwoChosen();
    act(() => bar().blur());
    expect(document.activeElement).toBe(document.body);
    await user.click(bar());

    await user.keyboard("{Enter}");

    expect(onGoTo).toHaveBeenCalledTimes(1);
    expect(onGoTo).toHaveBeenCalledWith(top);
  });

  it("returns a lower Check in to the Go to above it on Esc, closing its fields until ↓ chooses it again", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(201, summary())));
    vi.stubGlobal("fetch", fetchMock);
    const onGoTo = vi.fn();
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }), { onGoTo });
    await user.type(bar(), "W1AW/P");
    await user.keyboard("{ArrowDown}");
    expect(options()[1]).toHaveAttribute("data-result-kind", "check-in");
    expect(screen.getByLabelText(/relayed by/i)).toBeInTheDocument();

    await user.keyboard("{Escape}");
    expect(bar()).toHaveAttribute("aria-expanded", "false");
    expect(bar()).toHaveValue("W1AW/P");
    expect(screen.queryByLabelText(/relayed by/i)).toBeNull();

    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
    expect(screen.queryByLabelText(/relayed by/i)).toBeNull();
    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);
    expect(screen.getByLabelText(/relayed by/i)).toBeInTheDocument();

    await user.keyboard("{Escape}{Enter}");
    expect(onGoTo).toHaveBeenCalledWith(uuid(0x10));
    expect(postBodies(fetchMock)).toHaveLength(0);
  });

  it("reopens on the top option after Esc closed the results on a lower one", async () => {
    const { user } = await secondOfTwoChosen();
    await user.keyboard("{Escape}{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
  });

  it("takes a chained stage's top option after Esc closed its results on a lower one", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const setWorking = vi.fn();
    renderBar(
      seededStore({ roster: [row(0x10, "W1AW"), row(0x11, "K2ABC"), row(0x12, "N1XYZ")] }),
      { setWorking },
    );
    await user.type(bar(), "set working{Enter}");
    expect(chips()).toHaveLength(1);
    expect(options().length).toBeGreaterThan(1);
    await user.keyboard("{ArrowDown}{Escape}");
    expect(chips()).toHaveLength(1);
    expect(bar()).toHaveAttribute("aria-expanded", "false");

    await user.keyboard("{Enter}");

    expect(setWorking).toHaveBeenCalledTimes(1);
    expect(setWorking).toHaveBeenCalledWith(uuid(0x10));
  });

  it("keeps a lower Check in chosen when Tab moves into its fields", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(201, summary())));
    vi.stubGlobal("fetch", fetchMock);
    const onGoTo = vi.fn();
    renderBar(seededStore({ roster: [row(0x10, "W1AW")] }), { onGoTo });
    await user.type(bar(), "W1AW/P");
    await user.keyboard("{ArrowDown}");
    expect(options()[1]).toHaveAttribute("data-result-kind", "check-in");

    await user.tab();
    expect(document.activeElement).toBe(screen.getByLabelText(reportShapeForMode(undefined).ariaHint));
    await user.keyboard("{Enter}");

    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    expect(postBodies(fetchMock)[0]).toMatchObject({ callsign: "W1AW/P" });
    expect(onGoTo).not.toHaveBeenCalled();
  });
});

describe("MagicBar — an implausible relaying station", () => {
  async function typeCheckInWithRelay(relayed: string) {
    const user = userEvent.setup();
    const store = seededStore({ connections: [hfWay(14_250_000), echolinkWay()] });
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(201, summary())));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);
    await user.type(bar(), "K9XYZ");
    await user.type(screen.getByLabelText(reportShapeForMode(undefined).ariaHint), "59");
    await user.click(stayingRadio(1));
    const way = wayInRadios().findIndex((radio) => radio.getAttribute("aria-checked") !== "true");
    await user.click(wayInRadios()[way] as HTMLElement);
    const relayedBy = screen.getByLabelText(/relayed by/i);
    await user.type(relayedBy, relayed);
    return { user, store, fetchMock, relayedBy, way };
  }

  const stayingRadio = (index: number): HTMLElement =>
    within(screen.getByRole("radiogroup", { name: /staying/i })).getAllByRole("radio")[index] as HTMLElement;
  const wayInRadios = (): HTMLElement[] =>
    within(screen.getByRole("radiogroup", { name: /way in/i })).getAllByRole("radio");

  async function expectRefused(
    store: ReturnType<typeof seededStore>,
    fetchMock: ReturnType<typeof vi.fn>,
    way: number,
  ) {
    await act(async () => {});
    expect(store.getState().pending.size).toBe(0);
    expect(postBodies(fetchMock)).toHaveLength(0);
    expect(bar()).toHaveValue("K9XYZ");
    const relayedBy = screen.getByLabelText(/relayed by/i);
    expect(relayedBy).toHaveValue("not a callsign");
    expect(screen.getByLabelText(reportShapeForMode(undefined).ariaHint)).toHaveValue("59");
    expect(stayingRadio(1)).toHaveAttribute("aria-checked", "true");
    expect(wayInRadios()[way]).toHaveAttribute("aria-checked", "true");
    expect(document.activeElement).toBe(relayedBy);
    expect(decision().textContent).not.toBe("");
  }

  it("refuses Enter from the bar, keeping every field and focusing Relayed by", async () => {
    const { user, store, fetchMock, way } = await typeCheckInWithRelay("not a callsign");
    await user.click(bar());
    await user.keyboard("{Enter}");
    await expectRefused(store, fetchMock, way);
  });

  it("moves focus to Relayed by again when the same relay is refused a second time", async () => {
    const { user, store, fetchMock, way } = await typeCheckInWithRelay("not a callsign");
    await user.click(bar());
    await user.keyboard("{Enter}");
    await expectRefused(store, fetchMock, way);

    await user.click(bar());
    await user.keyboard("{Enter}");
    await expectRefused(store, fetchMock, way);
  });

  it("refuses Enter from the Relayed by field", async () => {
    const { user, store, fetchMock, way } = await typeCheckInWithRelay("not a callsign");
    await user.keyboard("{Enter}");
    await expectRefused(store, fetchMock, way);
  });

  it.each<[string, (way: number) => HTMLElement]>([
    ["Report", () => screen.getByLabelText(reportShapeForMode(undefined).ariaHint)],
    ["the chosen Staying radio", () => stayingRadio(1)],
    ["the chosen Way in chip", (way) => wayInRadios()[way] as HTMLElement],
  ])("refuses Enter from %s", async (_, field) => {
    const { user, store, fetchMock, way } = await typeCheckInWithRelay("not a callsign");
    act(() => field(way).focus());
    await user.keyboard("{Enter}");
    await expectRefused(store, fetchMock, way);
  });

  it("stops the refusal standing once the relay is corrected, so the check-in is confirmed", async () => {
    const { user, store, fetchMock, relayedBy } = await typeCheckInWithRelay("not a callsign");
    await user.keyboard("{Enter}");
    const refusal = decision().textContent;
    expect(refusal).not.toBe("");

    await user.clear(relayedBy);
    await user.type(relayedBy, "W3REL{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    const clientEventId = postBodies(fetchMock)[0]?.clientEventId as string;
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x98), "K9XYZ", clientEventId)));

    expect(decision().textContent).not.toBe("");
    expect(decision().textContent).not.toBe(refusal);
  });

  it("moves focus to Relayed by when the refused Check in was clicked with its fields not shown", async () => {
    const user = userEvent.setup();
    const store = seededStore({ roster: [row(0x10, "W1AW")] });
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(201, summary())));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);
    await user.type(bar(), "K9XYZ");
    await user.type(screen.getByLabelText(/relayed by/i), "not a callsign");
    // W1AW/P ranks Go to first, so the fields are away while the relay is still held.
    await user.clear(bar());
    await user.type(bar(), "W1AW/P");
    expect(screen.queryByLabelText(/relayed by/i)).toBeNull();
    expect(options()[1]).toHaveAttribute("data-result-kind", "check-in");

    await user.click(options()[1] as HTMLElement);
    await act(async () => {});

    expect(store.getState().pending.size).toBe(0);
    expect(postBodies(fetchMock)).toHaveLength(0);
    expect(bar()).toHaveValue("W1AW/P");
    const relayedBy = screen.getByLabelText(/relayed by/i);
    expect(relayedBy).toHaveValue("not a callsign");
    expect(document.activeElement).toBe(relayedBy);
    expect(decision().textContent).not.toBe("");
  });

  describe("on the phone layout, which has no Relayed by field", () => {
    async function narrowedWithRelay(relayed: string) {
      const typed = await typeCheckInWithRelay(relayed);
      act(() => {
        setWidth(340);
        window.dispatchEvent(new Event("resize"));
      });
      expect(screen.getByRole("form")).toHaveAttribute("data-layout-mode", "stacked-card");
      expect(screen.queryByLabelText(/relayed by/i)).toBeNull();
      return typed;
    }

    it.each([
      ["Enter", async (user: ReturnType<typeof userEvent.setup>) => {
        await user.click(bar());
        await user.keyboard("{Enter}");
      }],
      ["the Check in button", async (user: ReturnType<typeof userEvent.setup>) => {
        await user.click(document.querySelector("button[type='submit']") as HTMLElement);
      }],
    ])("checks in on %s whatever relay was left behind, and sends none", async (_, commit) => {
      const { user, store, fetchMock } = await narrowedWithRelay("not a callsign");
      await commit(user);

      await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
      expect(postBodies(fetchMock)[0]).toMatchObject({ callsign: "K9XYZ" });
      expect(Object.hasOwn(postBodies(fetchMock)[0] ?? {}, "relayedBy")).toBe(false);
      expect(selectRoster(store.getState()).filter((entry) => entry.optimistic)).toHaveLength(1);
    });

    it("sends no relay even when the one left behind is a callsign", async () => {
      const { user, store, fetchMock } = await narrowedWithRelay("W3REL");
      await user.click(bar());
      await user.keyboard("{Enter}");

      await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
      expect(Object.hasOwn(postBodies(fetchMock)[0] ?? {}, "relayedBy")).toBe(false);
      const [pendingRow] = selectRoster(store.getState()).filter((entry) => entry.optimistic);
      expect(pendingRow?.relayedBy ?? null).toBeNull();
    });
  });

  it("keeps the refusal standing past an earlier station's echo", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(201, summary())));
    vi.stubGlobal("fetch", fetchMock);
    renderBar(store);
    await user.type(bar(), "W1AW{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    await user.type(bar(), "K9XYZ");
    await user.type(screen.getByLabelText(/relayed by/i), "not a callsign{Enter}");
    const refusal = decision().textContent;
    expect(refusal).not.toBe("");

    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x98), "W1AW", uuid(0xc1))));
    expect(decision().textContent).toBe(refusal);
    expect(postBodies(fetchMock)).toHaveLength(1);
  });

  it("commits a whitespace-only relaying station with no relayedBy key", async () => {
    const { user, fetchMock } = await typeCheckInWithRelay("   ");
    await user.keyboard("{Enter}");
    await waitFor(() => expect(postBodies(fetchMock)).toHaveLength(1));
    expect(Object.hasOwn(postBodies(fetchMock)[0] ?? {}, "relayedBy")).toBe(false);
  });
});

describe("MagicBar — a held / or n", () => {
  function renderWithOutside() {
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore());
    const outside = screen.getByRole("button", { name: "elsewhere" });
    act(() => outside.focus());
    return outside;
  }

  it.each([
    ["n", "n", "KeyN"],
    ["n", "N", "KeyN"],
    ["/", "/", "Slash"],
  ])("focuses the bar once on a held %s and swallows every repeat (%s) until its keyup", (first, repeat, code) => {
    const outside = renderWithOutside();
    expect(fireEvent.keyDown(outside, { key: first, code })).toBe(false);
    expect(document.activeElement).toBe(bar());

    for (let i = 0; i < 3; i += 1) {
      expect(fireEvent.keyDown(bar(), { key: repeat, code, repeat: true })).toBe(false);
    }
    expect(bar()).toHaveValue("");
    fireEvent.keyUp(bar(), { key: "Shift", code: "ShiftLeft" });
    expect(fireEvent.keyDown(bar(), { key: repeat, code, repeat: true })).toBe(false);

    fireEvent.keyUp(bar(), { key: repeat, code });
    expect(fireEvent.keyDown(bar(), { key: first, code })).toBe(true);
    expect(fireEvent.keyDown(bar(), { key: first, code, repeat: true })).toBe(true);
  });

  it("swallows a held / whose repeats change character when Shift goes down mid-hold", () => {
    const outside = renderWithOutside();
    expect(fireEvent.keyDown(outside, { key: "/", code: "Slash" })).toBe(false);
    fireEvent.keyDown(bar(), { key: "Shift", code: "ShiftLeft" });

    expect(fireEvent.keyDown(bar(), { key: "?", code: "Slash", shiftKey: true, repeat: true })).toBe(false);

    fireEvent.keyUp(bar(), { key: "?", code: "Slash", shiftKey: true });
    expect(fireEvent.keyDown(bar(), { key: "/", code: "Slash" })).toBe(true);
    expect(fireEvent.keyDown(bar(), { key: "/", code: "Slash", repeat: true })).toBe(true);
  });

  it("swallows and then releases a / typed with Shift when Shift is let go first", () => {
    const outside = renderWithOutside();
    expect(fireEvent.keyDown(outside, { key: "/", code: "Digit7", shiftKey: true })).toBe(false);
    expect(document.activeElement).toBe(bar());
    fireEvent.keyUp(bar(), { key: "Shift", code: "ShiftLeft" });

    expect(fireEvent.keyDown(bar(), { key: "7", code: "Digit7", repeat: true })).toBe(false);

    fireEvent.keyUp(bar(), { key: "7", code: "Digit7" });
    expect(fireEvent.keyDown(bar(), { key: "/", code: "Digit7", shiftKey: true })).toBe(true);
    expect(fireEvent.keyDown(bar(), { key: "/", code: "Digit7", shiftKey: true, repeat: true })).toBe(true);
  });

  it("swallows a repeat aimed at a field other than the bar", () => {
    const outside = renderWithOutside();
    const other = document.createElement("input");
    document.body.appendChild(other);
    try {
      fireEvent.keyDown(outside, { key: "n", code: "KeyN" });
      expect(fireEvent.keyDown(other, { key: "n", code: "KeyN", repeat: true })).toBe(false);
      fireEvent.keyUp(other, { key: "n", code: "KeyN" });
      expect(fireEvent.keyDown(other, { key: "n", code: "KeyN", repeat: true })).toBe(true);
    } finally {
      other.remove();
    }
  });

  it("lets a held n that began in the bar repeat", () => {
    renderWithOutside();
    act(() => bar().focus());
    expect(fireEvent.keyDown(bar(), { key: "n", code: "KeyN" })).toBe(true);
    expect(fireEvent.keyDown(bar(), { key: "n", code: "KeyN", repeat: true })).toBe(true);
  });

  it("lets another key's repeats type while a held n is swallowed", () => {
    const outside = renderWithOutside();
    fireEvent.keyDown(outside, { key: "n", code: "KeyN" });
    expect(fireEvent.keyDown(bar(), { key: "x", code: "KeyX", repeat: true })).toBe(true);
    expect(fireEvent.keyDown(bar(), { key: "n", code: "KeyN", repeat: true })).toBe(false);
  });

  it("holds a key that reports no code by its key, so other code-less keys still repeat", () => {
    const outside = renderWithOutside();
    expect(fireEvent.keyDown(outside, { key: "n" })).toBe(false);
    expect(fireEvent.keyDown(bar(), { key: "x", repeat: true })).toBe(true);
    expect(fireEvent.keyDown(bar(), { key: "n", repeat: true })).toBe(false);
    fireEvent.keyUp(bar(), { key: "x" });
    expect(fireEvent.keyDown(bar(), { key: "n", repeat: true })).toBe(false);
  });

  it("forgets the held key when the window loses focus", () => {
    const outside = renderWithOutside();
    fireEvent.keyDown(outside, { key: "n", code: "KeyN" });
    fireEvent.blur(window);
    expect(fireEvent.keyDown(bar(), { key: "n", code: "KeyN", repeat: true })).toBe(true);
  });
});

describe("MagicBar — Esc in the optional fields", () => {
  async function typedCheckIn() {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const onEscapeToStrip = vi.fn();
    renderBar(seededStore({ connections: [hfWay(14_250_000), echolinkWay()] }), { onEscapeToStrip });
    await user.type(bar(), "K9XYZ");
    await user.type(screen.getByLabelText(reportShapeForMode(undefined).ariaHint), "59");
    await user.type(screen.getByLabelText(/relayed by/i), "W3REL");
    return { user, onEscapeToStrip };
  }

  function expectKept(): void {
    expect(bar()).toHaveValue("K9XYZ");
    expect(screen.getByLabelText(reportShapeForMode(undefined).ariaHint)).toHaveValue("59");
    expect(screen.getByLabelText(/relayed by/i)).toHaveValue("W3REL");
  }

  const fields: readonly [string, () => HTMLElement][] = [
    ["Report", () => screen.getByLabelText(reportShapeForMode(undefined).ariaHint)],
    ["a Staying radio", () => within(screen.getByRole("radiogroup", { name: /staying/i })).getAllByRole("radio")[0] as HTMLElement],
    ["the other Staying radio", () => within(screen.getByRole("radiogroup", { name: /staying/i })).getAllByRole("radio")[1] as HTMLElement],
    ["a Way in chip", () => within(screen.getByRole("radiogroup", { name: /way in/i })).getAllByRole("radio")[0] as HTMLElement],
    ["Relayed by", () => screen.getByLabelText(/relayed by/i)],
  ];

  it.each(fields)("hands focus to the strip from %s, once per press, keeping every value", async (_, field) => {
    const { user, onEscapeToStrip } = await typedCheckIn();
    act(() => field().focus());

    await user.keyboard("{Escape}");

    expect(onEscapeToStrip).toHaveBeenCalledTimes(1);
    expectKept();
  });

  it("hands focus to the strip from the Way in free-text box", async () => {
    const { user, onEscapeToStrip } = await typedCheckIn();
    await user.click(within(screen.getByRole("radiogroup", { name: /way in/i })).getAllByRole("radio").at(-1) as HTMLElement);
    const other = screen.getByLabelText(/another way in/i);
    await user.type(other, "Zello");

    await user.keyboard("{Escape}");

    expect(onEscapeToStrip).toHaveBeenCalledTimes(1);
    expect(other).toHaveValue("Zello");
    expectKept();
  });

  it("withdraws a standing close-net question from a field, and goes no further", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const onEscapeToStrip = vi.fn();
    renderBar(seededStore(), { onEscapeToStrip });
    await user.type(bar(), "close net{Enter}");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    await user.click(bar());
    await user.type(bar(), "K9XYZ");
    act(() => screen.getByLabelText(/relayed by/i).focus());

    await user.keyboard("{Escape}");

    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(onEscapeToStrip).not.toHaveBeenCalled();
    expect(bar()).toHaveValue("K9XYZ");
  });

  it("does not hand on the Esc the main input already handled", async () => {
    const { user, onEscapeToStrip } = await typedCheckIn();
    await user.click(bar());
    await user.keyboard("{ArrowDown}");
    expect(bar()).toHaveAttribute("aria-expanded", "true");

    await user.keyboard("{Escape}");

    expect(bar()).toHaveAttribute("aria-expanded", "false");
    expect(onEscapeToStrip).not.toHaveBeenCalled();

    // With the results closed, the next Esc is the last step, handed on once.
    await user.keyboard("{Escape}");
    expect(onEscapeToStrip).toHaveBeenCalledTimes(1);
  });
});

describe("MagicBar — the console's channel 1, Set working… and the strip", () => {
  function ConsoleStatus(props: Partial<MagicBarProps> & { readonly store: ReturnType<typeof createSessionStore> }) {
    const status = useDecisionStatus();
    return (
      <div>
        <p data-console-status>{status.text}</p>
        <MagicBar
          sessionId="abc"
          scheduleTimeout={fakeClock().scheduleTimeout}
          mintClientEventId={() => uuid(0xc0 + (minted += 1))}
          lookup={() => Promise.resolve(NOT_FOUND)}
          lookupDelayMs={0}
          decisionStatus={status}
          {...props}
        />
      </div>
    );
  }

  it("reports into the console's decision status and renders no region of its own", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(jsonResponse(400, { type: "/errors/callsign-invalid", status: 400 })),
    );
    render(<ConsoleStatus store={store} />);

    await user.type(bar(), "K2ABC{Enter}");

    expect(document.querySelector("[data-decision-status]")).toBeNull();
    await waitFor(() =>
      expect(document.querySelector("[data-console-status]")).toHaveTextContent(
        messageForProblemType("/errors/callsign-invalid"),
      ),
    );
  });

  it("reports a never-echoed check-in as a standing failure naming the callsign", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const clock = fakeClock();
    // The POST never answers: the echo wait is silent only after a saved one.
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(new Promise<Response>(() => {})));
    renderBar(store, { scheduleTimeout: clock.scheduleTimeout });

    await user.type(bar(), "K2ABC{Enter}");
    await waitFor(() => expect(clock.armed).toHaveLength(1));
    expect(decision().textContent).toBe("");
    act(() => clock.fireAll());

    expect(store.getState().pending.size).toBe(0);
    expect(decision()).toHaveTextContent("K2ABC");
    const failure = decision().textContent;
    // A later echo of the same commit confirms nothing over it: it stands.
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x50), "K2ABC", uuid(0xc1))));
    expect(decision().textContent).toBe(failure);
  });

  it("moves focus to the bar's input when its fields unmount under focus, keeping the typed text", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const store = seededStore();
    renderBar(store);

    await user.type(bar(), "K2ABC");
    const report = screen.getByLabelText(reportShapeForMode(undefined).ariaHint);
    await user.click(report);
    await user.keyboard("59");
    // Another console checks the typed callsign in: Go to now ranks first.
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x50), "K2ABC", uuid(0xd9))));

    expect(screen.queryByLabelText(reportShapeForMode(undefined).ariaHint)).toBeNull();
    expect(document.activeElement).toBe(bar());
    expect(bar()).toHaveValue("K2ABC");
  });

  it("hands Esc at its last step to the strip, keeping the typed text", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const onEscapeToStrip = vi.fn();
    renderBar(seededStore(), { onEscapeToStrip });

    await user.type(bar(), "clo");
    await user.keyboard("{Escape}");
    expect(onEscapeToStrip).not.toHaveBeenCalled();
    await user.keyboard("{Escape}");
    expect(onEscapeToStrip).toHaveBeenCalledTimes(1);
    expect(bar()).toHaveValue("clo");
  });

  it("offers Set working… over the roster minus the working station, and hands the station on", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const setWorking = vi.fn();
    renderBar(
      seededStore({ workingCheckInId: uuid(0x10), roster: [row(0x10, "W1AW"), row(0x11, "K2ABC")] }),
      { setWorking },
    );

    await user.type(bar(), "set working{Enter}");
    expect(options().map((option) => option.getAttribute("aria-label"))).toEqual(["K2ABC"]);
    await user.keyboard("{Enter}");
    expect(setWorking).toHaveBeenCalledWith(uuid(0x11));
  });

  it("asks for the grants once, however often the console re-renders before they arrive", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const store = seededStore();
    const loadGrants = vi.fn().mockReturnValue(new Promise(() => {}));
    renderBar(store, { loadGrants });

    await user.type(bar(), "revoke{Enter}");
    await waitFor(() => expect(loadGrants).toHaveBeenCalledTimes(1));
    // Each folded event re-renders the bar; the pending request must survive them.
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x50), "K2ABC", uuid(0xc1))));
    act(() => store.getState().applyEvent(checkinAdded(3, uuid(0x51), "K3ABC", uuid(0xc2))));

    expect(loadGrants).toHaveBeenCalledTimes(1);
  });

  it("does not offer Set working… without a roll call to hand it to", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ roster: [row(0x10, "W1AW"), row(0x11, "K2ABC")] }));

    await user.type(bar(), "set working");
    expect(document.querySelector("[data-action-id='set-working']")).toBeNull();
  });
});

// --- Started from outside: the Session menu and the frequency pills -------------

describe("MagicBar startAction (the Session menu's and the pills' way in)", () => {
  /** The bar with a handle and an origin button standing for the menu trigger. */
  function started(store = seededStore(), props: Partial<MagicBarProps> = {}) {
    const handle = createRef<MagicBarHandle>();
    const view = renderBar(store, { ref: handle, ...props });
    const origin = screen.getByRole("button", { name: "elsewhere" });
    const returnFocus = vi.fn(() => origin.focus());
    const start = (...args: Parameters<MagicBarHandle["startAction"]>) =>
      act(() => handle.current?.startAction(...args));
    return { handle, view, origin, returnFocus, start };
  }

  const hfOption = (store: ReturnType<typeof seededStore>) => {
    const connection = store.getState().session.connections[0]!;
    return { id: connection.id, label: "HF", value: { kind: "connection" as const, connection } };
  };

  it("opens a staged action's chain at its first stage, focus in the bar", async () => {
    vi.stubGlobal("fetch", vi.fn());
    const { origin, start } = started(seededStore({ roster: [row(0x10, "W1AW")] }));
    origin.focus();
    start("set-precedence", [], () => {});

    expect(chips()).toHaveLength(1);
    expect(bar()).toHaveFocus();
    expect(options().map((o) => o.getAttribute("aria-label"))).toEqual(["W1AW"]);
  });

  it("opens a chain started with stages filled on its first option, whatever the bar had chosen", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const store = seededStore({ roster: [row(0x10, "W1AW")] });
    const { start } = started(store);
    await user.type(bar(), "remove");
    await user.keyboard("{ArrowDown}");
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[1]?.id);

    const station = selectRoster(store.getState()).find((candidate) => candidate.key === uuid(0x10))!;
    start("set-precedence", [stationOption(station)], () => {});

    expect(chips()).toHaveLength(2);
    expect(bar().getAttribute("aria-activedescendant")).toBe(options()[0]?.id);
  });

  it("fills the stages it is given and waits for the next, so a pill's connection is already chosen", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const store = seededStore();
    const { start } = started(store, { api: api.asApi });
    start("change-frequency", [hfOption(store)], () => {});

    expect(chips()).toHaveLength(2);
    expect(bar()).toHaveFocus();
    await user.type(bar(), "14.300{Enter}");
    await waitFor(() =>
      expect(api.changeFrequency).toHaveBeenCalledWith("abc", store.getState().session.connections[0]!.id, "14.300"),
    );
  });

  it("does nothing for an action the viewer is not offered now", async () => {
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const relay = started(seededStore({ viewerRole: "relay" }), { api: api.asApi });
    relay.start("close-net", [], relay.returnFocus);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    relay.view.unmount();

    const ncs = started(seededStore(), { api: api.asApi });
    ncs.start("take-control", [], ncs.returnFocus);
    await act(async () => {});
    expect(api.claimControl).not.toHaveBeenCalled();
    expect(chips()).toHaveLength(0);
    expect(ncs.returnFocus).not.toHaveBeenCalled();
  });

  it("runs a no-stage action at once, reports it on channel 1 and returns focus to where it was started", async () => {
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const { origin, returnFocus, start } = started(seededStore(), { api: api.asApi });
    start("reorder-by-precedence", [], returnFocus);

    await waitFor(() => expect(returnFocus).toHaveBeenCalledTimes(1));
    expect(api.reorderRoster).toHaveBeenCalledTimes(1);
    expect(origin).toHaveFocus();
    await waitFor(() => expect(decision().textContent).not.toBe(""));
  });

  it("returns focus to where it was started when the server refuses, the failure on channel 1", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    api.reorderRoster.mockRejectedValue(new ProblemError({ type: "/errors/forbidden", status: 403 }));
    const { origin, returnFocus, start } = started(seededStore({ roster: [row(0x10, "W1AW")] }), { api: api.asApi });
    start("set-precedence", [], returnFocus);
    api.updateCheckIn.mockRejectedValue(new ProblemError({ type: "/errors/stale-version", status: 409 }));
    await user.type(bar(), "w1aw{Enter}");
    await user.type(bar(), "pri{Enter}");

    await waitFor(() => expect(returnFocus).toHaveBeenCalledTimes(1));
    expect(origin).toHaveFocus();
    await waitFor(() => expect(decision().textContent).not.toBe(""));
  });

  it("returns focus to where it was started when Esc drops the chain's first stage", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const { origin, returnFocus, start } = started(seededStore({ roster: [row(0x10, "W1AW")] }));
    start("set-precedence", [], returnFocus);
    // The first Esc closes the results; the next drops the first stage.
    await user.keyboard("{Escape}{Escape}");

    expect(chips()).toHaveLength(0);
    expect(returnFocus).toHaveBeenCalledTimes(1);
    expect(origin).toHaveFocus();
  });

  it("abandons a pill's chain whole at its first open stage, back to the pill", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const store = seededStore();
    const { origin, returnFocus, start } = started(store);
    start("change-frequency", [hfOption(store)], returnFocus);
    // The first Esc closes the results, as in every chain.
    await user.keyboard("{Escape}{Escape}");

    expect(chips()).toHaveLength(0);
    expect(origin).toHaveFocus();
  });

  it("opens the close question, and Cancel returns focus to where it was started", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const { origin, returnFocus, start } = started(seededStore(), { api: api.asApi });
    start("close-net", [], returnFocus);
    const dialog = screen.getByRole("alertdialog");
    await user.click(within(dialog).getByRole("button", { name: /cancel/i }));

    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(api.closeSession).not.toHaveBeenCalled();
    expect(origin).toHaveFocus();
  });

  it("returns focus to where Close net… was started once the close settles", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const { returnFocus, start } = started(seededStore(), { api: api.asApi });
    start("close-net", [], returnFocus);
    await user.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: /close net/i }));

    await waitFor(() => expect(returnFocus).toHaveBeenCalledTimes(1));
    expect(api.closeSession).toHaveBeenCalledTimes(1);
  });

  it("keeps a chain started in the bar in the bar when Esc drops its first stage", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const { returnFocus, start } = started(seededStore({ roster: [row(0x10, "W1AW")] }));
    start("reorder-by-precedence", [], returnFocus);
    await waitFor(() => expect(returnFocus).toHaveBeenCalledTimes(1));
    await user.click(bar());
    await user.type(bar(), "set prec{Enter}");
    await user.keyboard("{Escape}{Escape}");

    expect(chips()).toHaveLength(0);
    expect(bar()).toHaveFocus();
    expect(returnFocus).toHaveBeenCalledTimes(1);
  });

  it("hands Net note… to the console with where focus goes back, from the handle and from the bar", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const onOpenNetNote = vi.fn();
    const { returnFocus, start } = started(seededStore(), { onOpenNetNote });
    start("net-note", [], returnFocus);
    expect(onOpenNetNote).toHaveBeenCalledTimes(1);
    onOpenNetNote.mock.calls[0]![0]();
    expect(returnFocus).toHaveBeenCalledTimes(1);

    await user.click(bar());
    await user.type(bar(), "net note{Enter}");
    expect(onOpenNetNote).toHaveBeenCalledTimes(2);
    screen.getByRole("button", { name: "elsewhere" }).focus();
    act(() => onOpenNetNote.mock.calls[1]![0]());
    expect(bar()).toHaveFocus();
  });

  it("takes control while stalled through the registry call, and reports it", async () => {
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const { returnFocus, start } = started(seededStore({ controlState: "stalled" }), { api: api.asApi });
    start("take-control", [], returnFocus);
    await waitFor(() => expect(api.claimControl).toHaveBeenCalledWith("abc"));
    await waitFor(() => expect(returnFocus).toHaveBeenCalledTimes(1));
  });

  it("keeps the origin of a run already in flight when a second action starts from outside", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const reorder = deferred<ReturnType<typeof summary>>();
    api.reorderRoster.mockReturnValue(reorder.promise);
    const store = seededStore();
    const { start } = started(store, { api: api.asApi });
    const first = vi.fn();
    const second = vi.fn();
    start("reorder-by-precedence", [], first);
    start("change-frequency", [hfOption(store)], second);
    expect(chips()).toHaveLength(2);
    await act(async () => {
      reorder.resolve(summary());
    });

    await waitFor(() => expect(first).toHaveBeenCalledTimes(1));
    expect(second).not.toHaveBeenCalled();
    await user.keyboard("{Escape}{Escape}");
    expect(second).toHaveBeenCalledTimes(1);
  });

  it("leaves focus where the operator moved it while a started action awaited the server", async () => {
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const reorder = deferred<ReturnType<typeof summary>>();
    api.reorderRoster.mockReturnValue(reorder.promise);
    const { returnFocus, start } = started(seededStore(), { api: api.asApi });
    const away = document.createElement("button");
    document.body.appendChild(away);
    try {
      start("reorder-by-precedence", [], returnFocus);
      away.focus();
      await act(async () => {
        reorder.resolve(summary());
      });
      await waitFor(() => expect(api.reorderRoster).toHaveBeenCalledTimes(1));
      await act(async () => {});
      expect(returnFocus).not.toHaveBeenCalled();
      expect(away).toHaveFocus();
    } finally {
      away.remove();
    }
  });

  it("runs an action whose every stage arrives chosen, without reopening the chain", async () => {
    vi.stubGlobal("fetch", vi.fn());
    const api = fakeApi();
    const store = seededStore();
    const { returnFocus, start } = started(store, { api: api.asApi });
    const mhz = { id: "14.300", label: "14.300 MHz", value: { kind: "frequency" as const, mhz: "14.300" } };
    start("change-frequency", [hfOption(store), mhz], returnFocus);

    await waitFor(() =>
      expect(api.changeFrequency).toHaveBeenCalledWith("abc", store.getState().session.connections[0]!.id, "14.300"),
    );
    expect(chips()).toHaveLength(0);
    await waitFor(() => expect(returnFocus).toHaveBeenCalledTimes(1));
  });

  it("tells the console whether it holds unsent text", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const onHoldsText = vi.fn();
    renderBar(seededStore(), { onHoldsText });
    await user.type(bar(), "W1");
    expect(onHoldsText).toHaveBeenLastCalledWith(true);
    await user.clear(bar());
    expect(onHoldsText).toHaveBeenLastCalledWith(false);
  });
});

describe("MagicBar offer rules for stages that cannot complete", () => {
  it("says no operator holds a granted role instead of an empty Revoke role… stage", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore(), { loadGrants: () => Promise.resolve([]) });
    await user.type(bar(), "revoke{Enter}");

    await waitFor(() => expect(document.querySelector("[data-stage-empty='no-grants']")).not.toBeNull());
    expect(options()).toHaveLength(0);
  });

  it("says check-ins are paused for a callsign typed while the net is stalled", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    renderBar(seededStore({ controlState: "stalled" }));
    await user.type(bar(), "K9NEW");
    expect(document.querySelector("[data-no-match]")?.getAttribute("data-no-match")).toBe("paused");

    await user.clear(bar());
    await user.type(bar(), "zzzz");
    expect(document.querySelector("[data-no-match]")?.getAttribute("data-no-match")).toBe("no-match");
  });

  it("keeps Take check-ins on… usable out of sync: the stamp never leaves the browser", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const store = seededStore();
    store.getState().setConnection("out-of-sync");
    renderBar(store);
    await user.type(bar(), "take check{Enter}");
    await user.keyboard("{Enter}");
    expect(store.getState().viaStamp).toEqual({
      kind: "connection",
      connectionId: store.getState().session.connections[0]!.id,
    });
  });
});

describe("MagicBar Move station…", () => {
  const roster = [row(0x10, "W1AW"), row(0x11, "K2ABC"), row(0x12, "N3NNN")];
  const entry = (store: ReturnType<typeof seededStore>, n: number) =>
    selectRoster(store.getState()).find((candidate) => candidate.key === uuid(n))!;

  function started(store: ReturnType<typeof seededStore>, props: Partial<MagicBarProps> = {}) {
    const handle = createRef<MagicBarHandle>();
    const view = renderBar(store, { ref: handle, ...props });
    const origin = screen.getByRole("button", { name: "elsewhere" });
    const returnFocus = vi.fn(() => origin.focus());
    const start = (...args: Parameters<MagicBarHandle["startAction"]>) =>
      act(() => handle.current?.startAction(...args));
    return { view, origin, returnFocus, start };
  }

  it("is offered only with the console's arrangement", () => {
    vi.stubGlobal("fetch", vi.fn());
    const without = started(seededStore({ roster }));
    without.start("move-station", [], without.returnFocus);
    expect(chips()).toHaveLength(0);
    without.view.unmount();

    const store = seededStore({ roster });
    const withIt = started(store, { moveStation: vi.fn() });
    withIt.start("move-station", [], withIt.returnFocus);
    expect(chips()).toHaveLength(1);
  });

  it("from a handle opens at the anchor stage, runs on To bottom and hands focus back", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const moveStation = vi.fn();
    const store = seededStore({ roster });
    const { origin, returnFocus, start } = started(store, { moveStation });
    origin.focus();
    start("move-station", [stationOption(entry(store, 0x10))], returnFocus);

    expect(chips()).toHaveLength(2);
    expect(bar()).toHaveFocus();
    expect(options()).toHaveLength(4);

    await user.type(bar(), "to b{Enter}");

    expect(moveStation).toHaveBeenCalledWith({ key: uuid(0x10), anchor: { kind: "bottom" } });
    await waitFor(() => expect(returnFocus).toHaveBeenCalledTimes(1));
    expect(origin).toHaveFocus();
  });

  it("goes on to a neighbour after Before…, listing the group less the station, then runs", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const moveStation = vi.fn();
    const store = seededStore({ roster });
    const { start, returnFocus } = started(store, { moveStation });
    start("move-station", [stationOption(entry(store, 0x12))], returnFocus);

    await user.type(bar(), "before{Enter}");

    expect(moveStation).not.toHaveBeenCalled();
    expect(chips()).toHaveLength(3);
    expect(options().map((o) => o.getAttribute("aria-label"))).toEqual(["W1AW", "K2ABC"]);

    await user.type(bar(), "w1aw{Enter}");

    expect(moveStation).toHaveBeenCalledWith({ key: uuid(0x12), anchor: { kind: "before", key: uuid(0x10) } });
  });

  it("abandoned from a handle by Esc at the anchor stage, hands focus back and moves nothing", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const moveStation = vi.fn();
    const store = seededStore({ roster });
    const { origin, returnFocus, start } = started(store, { moveStation });
    origin.focus();
    start("move-station", [stationOption(entry(store, 0x10))], returnFocus);

    await user.keyboard("{Escape}{Escape}");

    expect(returnFocus).toHaveBeenCalledTimes(1);
    expect(origin).toHaveFocus();
    expect(chips()).toHaveLength(0);
    expect(moveStation).not.toHaveBeenCalled();
  });

  it("abandoned from the Session menu by Esc at the station stage, hands focus back to the trigger", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const moveStation = vi.fn();
    const store = seededStore({ roster });
    const { origin, returnFocus, start } = started(store, { moveStation });
    origin.focus();
    start("move-station", [], returnFocus);
    expect(chips()).toHaveLength(1);
    expect(bar()).toHaveFocus();

    await user.keyboard("{Escape}{Escape}");

    expect(returnFocus).toHaveBeenCalledTimes(1);
    expect(origin).toHaveFocus();
    expect(chips()).toHaveLength(0);
    expect(moveStation).not.toHaveBeenCalled();
  });

  it("offers a station alone on the roster only To top and To bottom", () => {
    vi.stubGlobal("fetch", vi.fn());
    const store = seededStore({ roster: [row(0x10, "W1AW")] });
    const { start, returnFocus } = started(store, { moveStation: vi.fn() });
    start("move-station", [stationOption(entry(store, 0x10))], returnFocus);

    expect(options()).toHaveLength(2);
  });

  it("moves a station another operator is editing: an arrangement edits no field", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", vi.fn());
    const moveStation = vi.fn();
    const store = seededStore({ roster });
    store.getState().applyLock({
      checkInId: uuid(0x11),
      holderCallsign: "KC1ABC",
      expiresAt: new Date(Date.now() + 60_000).toISOString(),
    });
    renderBar(store, { moveStation });

    await user.type(bar(), "move st{Enter}k2abc{Enter}to t{Enter}");

    expect(moveStation).toHaveBeenCalledWith({ key: uuid(0x11), anchor: { kind: "top" } });
  });
});

// --- Requests that never answer ----------------------------------------------------

// The real API module bounds every request; these follow the bar through it.
describe("MagicBar requests that never answer", () => {
  afterEach(() => {
    // A request left waiting on its bound would time out later, inside another test, and run
    // this bar's refusal path there: every one a test leaves unanswered has met its bound here.
    const waiting = requestsStillWaiting();
    vi.useRealTimers();
    // Unmounted before the check can fail, so one test's leftover cannot fail the next one's queries.
    cleanup();
    expect(waiting).toBe(0);
  });

  function requestsStillWaiting(): number {
    const stub: unknown = globalThis.fetch;
    if (!vi.isMockFunction(stub)) {
      return 0;
    }
    const { calls, settledResults } = stub.mock;
    return calls.filter((call: unknown[], index: number) => {
      const init = call[1] as RequestInit | undefined;
      return settledResults[index]?.type === "incomplete" && init?.signal?.aborted !== true;
    }).length;
  }

  /** The bar over a console-owned decision status the test can read and probe. */
  function renderWithStatus(store: ReturnType<typeof createSessionStore>, props: Partial<MagicBarProps> = {}) {
    const status: { current: DecisionStatus | null } = { current: null };
    function WithStatus(): ReturnType<typeof MagicBar> {
      const decisionStatus = useDecisionStatus();
      status.current = decisionStatus;
      return <MagicBar sessionId="abc" store={store} decisionStatus={decisionStatus} {...props} />;
    }
    minted = 0;
    render(
      <WithStatus />,
    );
    const text = (): string => status.current?.text ?? "";
    const stands = (): boolean => failureStands(() => status.current, text);
    return { status, text, stands };
  }

  const baseProps = (clock: ReturnType<typeof fakeClock>): Partial<MagicBarProps> => ({
    scheduleTimeout: clock.scheduleTimeout,
    mintClientEventId: () => uuid(0xc0 + (minted += 1)),
    lookup: () => Promise.resolve(NOT_FOUND),
    lookupDelayMs: 0,
  });

  const fakeTheClock = (): void => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  };

  // A keystroke, not user-event: its async wrapper waits on a timer the fake clock holds.
  const pressEnter = (): void => {
    act(() => {
      fireEvent.keyDown(bar(), { key: "Enter" });
    });
  };

  const elapse = async (ms: number): Promise<void> => {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ms);
    });
  };

  const checkInPosts = (fetchMock: ReturnType<typeof routedFetch>): number =>
    fetchMock.mock.calls.filter(([url, init]) => url === "/api/net-sessions/abc/check-ins" && init?.method === "POST")
      .length;

  it("frees the bar when a Set precedence… never answers: the next action is sent", async () => {
    const user = userEvent.setup();
    const fetchMock = routedFetch();
    vi.stubGlobal("fetch", fetchMock);
    const clock = fakeClock();
    const view = renderWithStatus(seededStore({ roster: [row(0x10, "W1AW")] }), baseProps(clock));
    const puts = () => fetchMock.mock.calls.filter(([, init]) => init?.method === "PUT").length;

    await user.type(bar(), "set prec{Enter}");
    await user.type(bar(), "w1aw{Enter}");
    await user.type(bar(), "pri");
    fakeTheClock();
    pressEnter();
    expect(puts()).toBe(1);

    await elapse(REQUEST_TIMEOUT_MS);
    expect(view.stands()).toBe(true);
    vi.useRealTimers();

    await user.type(bar(), "set prec{Enter}");
    await user.type(bar(), "w1aw{Enter}");
    await user.type(bar(), "rou");
    fakeTheClock();
    pressEnter();
    expect(puts()).toBe(2);
    await elapse(REQUEST_TIMEOUT_MS);
  });

  it("takes the refusal path when a check-in never answers: rolled back, restored, reported", async () => {
    const user = userEvent.setup();
    const fetchMock = routedFetch();
    vi.stubGlobal("fetch", fetchMock);
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC");
    fakeTheClock();
    pressEnter();
    expect(checkInPosts(fetchMock)).toBe(1);
    expect(bar()).toHaveValue("");
    // The echo wait (8 s) is shorter than the bound (10 s), so it runs out first.
    act(() => clock.fireAll());
    const unconfirmed = view.text();
    await elapse(REQUEST_TIMEOUT_MS);

    expect(store.getState().pending.size).toBe(0);
    expect(bar()).toHaveValue("K2ABC");
    // The timeout's own report replaces the echo wait's.
    expect(view.text()).not.toBe(unconfirmed);
    expect(view.stands()).toBe(true);
  });

  it("rolls back the row and its echo wait when the bound comes first", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", routedFetch());
    const store = seededStore();
    const clock = fakeClock();
    renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC");
    fakeTheClock();
    pressEnter();
    expect(store.getState().pending.size).toBe(1);
    await elapse(REQUEST_TIMEOUT_MS);

    expect(store.getState().pending.size).toBe(0);
    expect(clock.armed).toHaveLength(0);
  });

  it("restores nothing over text typed since a check-in that never answers", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", routedFetch());
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC");
    fakeTheClock();
    pressEnter();
    act(() => {
      fireEvent.change(bar(), { target: { value: "W1" } });
    });
    act(() => clock.fireAll());
    await elapse(REQUEST_TIMEOUT_MS);

    expect(store.getState().pending.size).toBe(0);
    expect(bar()).toHaveValue("W1");
    expect(view.stands()).toBe(true);
  });

  it("removes a saved check-in's unechoed row silently when the echo wait runs out", async () => {
    const user = userEvent.setup();
    vi.stubGlobal(
      "fetch",
      routedFetch((url) => (url === "/api/net-sessions/abc/check-ins" ? jsonResponse(201, summary()) : "hang")),
    );
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));
    act(() => view.status.current?.confirm("prior"));

    await user.type(bar(), "K2ABC{Enter}");
    await waitFor(() => expect(clock.armed).toHaveLength(1));
    // The POST has answered 201; only the echo is missing.
    await act(async () => {
      await Promise.resolve();
    });
    const before = view.text();
    act(() => clock.fireAll());

    expect(store.getState().pending.size).toBe(0);
    expect(view.text()).toBe(before);
    expect(view.stands()).toBe(false);
  });

  it("still reports an unconfirmed check-in when the echo wait runs out before the POST answers", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", routedFetch());
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC");
    fakeTheClock();
    pressEnter();
    expect(clock.armed).toHaveLength(1);
    act(() => clock.fireAll());

    expect(store.getState().pending.size).toBe(0);
    expect(view.stands()).toBe(true);
    // The unanswered POST meets its bound here, not inside a later test.
    await elapse(REQUEST_TIMEOUT_MS);
  });

  it("keeps the report for a check-in still unanswered beside one that was saved", async () => {
    const user = userEvent.setup();
    const answers = [jsonResponse(201, summary())];
    vi.stubGlobal(
      "fetch",
      routedFetch((url) => (url === "/api/net-sessions/abc/check-ins" ? (answers.shift() ?? "hang") : "hang")),
    );
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC{Enter}");
    await user.type(bar(), "W1AW");
    fakeTheClock();
    pressEnter();
    expect(clock.armed).toHaveLength(2);
    await act(async () => {
      await Promise.resolve();
    });
    act(() => clock.fireAll());

    expect(store.getState().pending.size).toBe(0);
    expect(view.stands()).toBe(true);
    // The unanswered POST meets its bound here, not inside a later test.
    await elapse(REQUEST_TIMEOUT_MS);
  });

  it("ends the echo wait when the echo arrives before the POST answers", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", routedFetch());
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC");
    fakeTheClock();
    pressEnter();
    expect(clock.armed).toHaveLength(1);
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x50), "K2ABC", uuid(0xc1))));

    expect(clock.armed).toHaveLength(0);
    act(() => clock.fireAll());
    expect(view.stands()).toBe(false);
    // The unanswered POST meets its bound here, not inside a later test.
    await elapse(REQUEST_TIMEOUT_MS);
  });

  const rosterRows = (store: ReturnType<typeof createSessionStore>, callsign: string): number =>
    selectRoster(store.getState()).filter((entry) => entry.callsign === callsign).length;

  it("leaves a check-in its echo confirmed alone when its POST then never answers", async () => {
    const user = userEvent.setup();
    const fetchMock = routedFetch();
    vi.stubGlobal("fetch", fetchMock);
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC");
    fakeTheClock();
    pressEnter();
    expect(checkInPosts(fetchMock)).toBe(1);
    // The server took the check-in and broadcast it; only the POST's own answer is lost.
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x50), "K2ABC", uuid(0xc1))));
    const confirmed = view.text();
    await elapse(REQUEST_TIMEOUT_MS);

    // The station is on the roster: a failure here would send the operator to enter it twice.
    // Read before the probe, which writes over the text.
    expect(view.text()).toBe(confirmed);
    expect(view.stands()).toBe(false);
    expect(bar()).toHaveValue("");
    expect(rosterRows(store, "K2ABC")).toBe(1);
    expect(checkInPosts(fetchMock)).toBe(1);
  });

  it("takes the refusal path when only another check-in's echo arrived before the POST never answers", async () => {
    const user = userEvent.setup();
    vi.stubGlobal("fetch", routedFetch());
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC");
    fakeTheClock();
    pressEnter();
    // Another console's check-in: its echo says nothing about this one.
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x51), "W1AW", uuid(0xee))));
    await elapse(REQUEST_TIMEOUT_MS);

    expect(store.getState().pending.size).toBe(0);
    expect(rosterRows(store, "K2ABC")).toBe(0);
    expect(bar()).toHaveValue("K2ABC");
    expect(view.stands()).toBe(true);
  });

  it("leaves a check-in its echo confirmed alone when its POST is then refused", async () => {
    const user = userEvent.setup();
    const held = deferred<Response>();
    const fetchMock = vi.fn().mockReturnValue(held.promise);
    vi.stubGlobal("fetch", fetchMock);
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC{Enter}");
    await waitFor(() => expect(clock.armed).toHaveLength(1));
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x50), "K2ABC", uuid(0xc1))));
    const confirmed = view.text();
    await act(async () => {
      held.resolve(jsonResponse(500, { type: "/errors/internal", status: 500 }));
      await held.promise;
    });
    // The refusal is read and thrown a few microtasks after the response arrives.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(view.text()).toBe(confirmed);
    expect(view.stands()).toBe(false);
    expect(bar()).toHaveValue("");
    expect(rosterRows(store, "K2ABC")).toBe(1);
  });

  it("confirms nothing when an echo arrives after the echo wait removed a saved row", async () => {
    const user = userEvent.setup();
    vi.stubGlobal(
      "fetch",
      routedFetch((url) => (url === "/api/net-sessions/abc/check-ins" ? jsonResponse(201, summary()) : "hang")),
    );
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC{Enter}");
    await waitFor(() => expect(clock.armed).toHaveLength(1));
    await act(async () => {
      await Promise.resolve();
    });
    act(() => clock.fireAll());
    const before = view.text();
    act(() => store.getState().applyEvent(checkinAdded(2, uuid(0x50), "K2ABC", uuid(0xc1))));

    expect(view.text()).toBe(before);
  });

  it("says nothing more when the POST answers 201 after the echo wait already reported", async () => {
    const user = userEvent.setup();
    const held = deferred<Response>();
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(held.promise));
    const store = seededStore();
    const clock = fakeClock();
    const view = renderWithStatus(store, baseProps(clock));

    await user.type(bar(), "K2ABC{Enter}");
    await waitFor(() => expect(clock.armed).toHaveLength(1));
    act(() => clock.fireAll());
    const reported = view.text();

    await act(async () => {
      held.resolve(jsonResponse(201, summary()));
      await held.promise;
    });

    expect(view.text()).toBe(reported);
    expect(store.getState().pending.size).toBe(0);
    expect(bar()).toHaveValue("");
  });
});

describe("MagicBar — the phone's Details button", () => {
  const LIVE_ROLES = "[role='status'], [role='alert'], [role='log'], [aria-live]";

  /** The bar beside the console's one decision status, which the test can write to as the strip would. */
  function renderPhoneBar(
    store: ReturnType<typeof createSessionStore>,
    props: Partial<MagicBarProps> = {},
  ) {
    const status: { current: DecisionStatus | null } = { current: null };
    function WithStatus(): ReturnType<typeof MagicBar> {
      const decisionStatus = useDecisionStatus();
      status.current = decisionStatus;
      return (
        <>
          <p data-console-status>{decisionStatus.text}</p>
          <MagicBar
            sessionId="abc"
            store={store}
            scheduleTimeout={fakeClock().scheduleTimeout}
            mintClientEventId={() => uuid(0xc0 + (minted += 1))}
            lookup={() => Promise.resolve(NOT_FOUND)}
            lookupDelayMs={0}
            decisionStatus={decisionStatus}
            {...props}
          />
          <button type="button">elsewhere</button>
        </>
      );
    }
    minted = 0;
    render(<WithStatus />);
    const said = (): string => document.querySelector("[data-console-status]")?.textContent ?? "";
    return { status, said };
  }

  const details = (): HTMLElement | null => document.querySelector("[data-details-button]");
  const checkInButton = (): HTMLElement =>
    screen.getByRole("form").querySelector("button[type='submit']") as HTMLElement;

  async function checkIn(user: ReturnType<typeof userEvent.setup>, callsign: string): Promise<void> {
    await user.type(bar(), `${callsign}{Enter}`);
  }

  function echo(store: ReturnType<typeof createSessionStore>, seq: number, checkInId: string, callsign: string, n: number): void {
    act(() => store.getState().applyEvent(checkinAdded(seq, checkInId, callsign, uuid(0xc0 + n))));
  }

  function resizeTo(width: number): void {
    act(() => {
      setWidth(width);
      window.dispatchEvent(new Event("resize"));
    });
  }

  it("appears after this console's own phone check-in is echoed, after Check in, inside the form and outside every live region", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    expect(details()).toBeNull();

    echo(store, 2, uuid(0x99), "K2ABC", 1);

    const button = details();
    expect(button).not.toBeNull();
    expect(checkInButton().nextElementSibling).toBe(button);
    expect(screen.getByRole("form").contains(button)).toBe(true);
    expect(button?.closest(LIVE_ROLES)).toBeNull();
    const visible = button?.textContent ?? "";
    const name = button?.getAttribute("aria-label") ?? visible;
    expect(visible).not.toBe("");
    expect(name.startsWith(visible)).toBe(true);
    expect(name).toContain("K2ABC");
  });

  it("adds the Details hint to the phone confirmation, which the desktop one lacks", async () => {
    const run = async (width: number): Promise<string> => {
      setWidth(width);
      const user = userEvent.setup();
      const store = seededStore();
      vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
      const { said } = renderPhoneBar(store);
      await checkIn(user, "K2ABC");
      echo(store, 2, uuid(0x99), "K2ABC", 1);
      const text = said();
      cleanup();
      return text;
    };
    const phone = await run(375);
    const desktop = await run(1024);

    expect(phone).toContain("K2ABC");
    expect(desktop).toContain("K2ABC");
    expect(phone).not.toBe(desktop);
  });

  it("draws no button at 640 px and up", async () => {
    setWidth(640);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);

    expect(details()).toBeNull();
  });

  it("draws the button at 320 px, a desktop at 400% zoom", async () => {
    setWidth(320);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);

    expect(details()).not.toBeNull();
  });

  it("asks the console for the echoed check-in's details when pressed, by keyboard", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    const onDetails = vi.fn();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    renderPhoneBar(store, { onDetails });
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);

    await user.tab();
    await user.tab();
    expect(document.activeElement).toBe(details());
    await user.keyboard("{Enter}");

    expect(onDetails).toHaveBeenCalledWith(uuid(0x99));
  });

  it("names the next phone check-in's station instead of the last", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const onDetails = vi.fn();
    renderPhoneBar(store, { onDetails });
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    await checkIn(user, "K3ABC");
    echo(store, 3, uuid(0x9a), "K3ABC", 2);

    const button = details();
    expect(button).not.toBeNull();
    const name = button?.getAttribute("aria-label") ?? button?.textContent ?? "";
    expect(name).toContain("K3ABC");
    expect(name).not.toContain("K2ABC");
    await user.click(details() as HTMLElement);
    expect(onDetails).toHaveBeenLastCalledWith(uuid(0x9a));
  });

  it("goes with the next channel-1 write: a strip decision, or a refusal", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const { status } = renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    expect(details()).not.toBeNull();
    act(() => status.current?.set("stub decision"));
    expect(details()).toBeNull();

    await checkIn(user, "K3ABC");
    echo(store, 3, uuid(0x9a), "K3ABC", 2);
    expect(details()).not.toBeNull();
    act(() => status.current?.reportFailure("stub refusal"));
    expect(details()).toBeNull();
  });

  it("stays while it has focus whatever channel 1 does, and goes when focus leaves it", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const { status } = renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    act(() => details()?.focus());
    act(() => status.current?.set("stub decision"));

    expect(details()).not.toBeNull();
    expect(document.activeElement).toBe(details());
    await user.click(screen.getByRole("button", { name: "elsewhere" }));
    expect(details()).toBeNull();
  });

  it("moves focus to the bar input when its station leaves the roster while it has focus", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    act(() => details()?.focus());
    expect(document.activeElement).toBe(details());

    act(() =>
      store.getState().applyEvent({
        seq: 3,
        kind: "checkin.removed",
        actorId: uuid(300),
        at: "2026-07-16T00:00:09Z",
        payload: { checkInId: uuid(0x99) },
      } as Parameters<ReturnType<typeof store.getState>["applyEvent"]>[0]),
    );

    expect(details()).toBeNull();
    expect(document.activeElement).toBe(bar());
  });

  it("moves focus to the bar input when the window widens past the phone while it has focus", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    act(() => details()?.focus());
    expect(document.activeElement).toBe(details());

    resizeTo(1024);

    expect(details()).toBeNull();
    expect(document.activeElement).toBe(bar());
  });

  it("draws none for a confirmation a standing failure suppresses", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const { status } = renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    act(() => status.current?.reportFailure("stub refusal"));
    echo(store, 2, uuid(0x99), "K2ABC", 1);

    expect(details()).toBeNull();
  });

  it("keeps naming the station it had when a later check-in's echo lands while it has focus", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const onDetails = vi.fn();
    renderPhoneBar(store, { onDetails });
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    await checkIn(user, "K3ABC");
    act(() => details()?.focus());
    expect(document.activeElement).toBe(details());

    echo(store, 3, uuid(0x9a), "K3ABC", 2);

    const focused = details();
    expect(focused).not.toBeNull();
    expect(document.activeElement).toBe(focused);
    const name = focused?.getAttribute("aria-label") ?? focused?.textContent ?? "";
    expect(name).toContain("K2ABC");
    expect(name).not.toContain("K3ABC");
    await user.keyboard("{Enter}");
    expect(onDetails).toHaveBeenLastCalledWith(uuid(0x99));
  });

  it("offers the later check-in once focus has left a button that was held for the earlier one", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const onDetails = vi.fn();
    renderPhoneBar(store, { onDetails });
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    await checkIn(user, "K3ABC");
    act(() => details()?.focus());
    echo(store, 3, uuid(0x9a), "K3ABC", 2);
    // Held for K2ABC while focused (the test above); K3ABC's line is the one channel 1 shows.
    expect(details()?.getAttribute("aria-label") ?? "").toContain("K2ABC");

    await user.click(screen.getByRole("button", { name: "elsewhere" }));

    const next = details();
    expect(next).not.toBeNull();
    const name = next?.getAttribute("aria-label") ?? next?.textContent ?? "";
    expect(name).toContain("K3ABC");
    await user.click(next as HTMLElement);
    expect(onDetails).toHaveBeenLastCalledWith(uuid(0x9a));
  });

  it("hands a held later offer the button when the focused one's station leaves the roster", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const onDetails = vi.fn();
    renderPhoneBar(store, { onDetails });
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    await checkIn(user, "K3ABC");
    act(() => details()?.focus());
    echo(store, 3, uuid(0x9a), "K3ABC", 2);

    act(() =>
      store.getState().applyEvent({
        seq: 4,
        kind: "checkin.removed",
        actorId: uuid(300),
        at: "2026-07-16T00:00:09Z",
        payload: { checkInId: uuid(0x99) },
      } as Parameters<ReturnType<typeof store.getState>["applyEvent"]>[0]),
    );

    // No blur fires for a removed node: the held offer must not wait for one.
    expect(document.activeElement).toBe(bar());
    const next = details();
    expect(next).not.toBeNull();
    expect(next?.getAttribute("aria-label") ?? next?.textContent ?? "").toContain("K3ABC");
    await user.click(next as HTMLElement);
    expect(onDetails).toHaveBeenLastCalledWith(uuid(0x9a));
  });

  it("offers a later check-in after a focused button's station left the roster", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    act(() => details()?.focus());
    act(() =>
      store.getState().applyEvent({
        seq: 3,
        kind: "checkin.removed",
        actorId: uuid(300),
        at: "2026-07-16T00:00:09Z",
        payload: { checkInId: uuid(0x99) },
      } as Parameters<ReturnType<typeof store.getState>["applyEvent"]>[0]),
    );
    expect(document.activeElement).toBe(bar());

    await checkIn(user, "K3ABC");
    echo(store, 4, uuid(0x9a), "K3ABC", 2);

    const next = details();
    expect(next).not.toBeNull();
    expect(next?.getAttribute("aria-label") ?? next?.textContent ?? "").toContain("K3ABC");
  });

  it("ties a later button to its own line again after a focused one was taken away", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const { status } = renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    act(() => details()?.focus());
    act(() =>
      store.getState().applyEvent({
        seq: 3,
        kind: "checkin.removed",
        actorId: uuid(300),
        at: "2026-07-16T00:00:09Z",
        payload: { checkInId: uuid(0x99) },
      } as Parameters<ReturnType<typeof store.getState>["applyEvent"]>[0]),
    );
    await checkIn(user, "K3ABC");
    echo(store, 4, uuid(0x9a), "K3ABC", 2);
    expect(details()).not.toBeNull();

    // The removed button fired no blur: its focus hold must not outlive it.
    act(() => status.current?.set("stub decision"));

    expect(details()).toBeNull();
  });

  it("goes when the net pauses, and a focused one hands focus to the bar input", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    act(() => details()?.focus());
    expect(document.activeElement).toBe(details());

    act(() =>
      store.getState().applyEvent({
        seq: 3,
        kind: "ncs.stalled",
        actorId: uuid(300),
        at: "2026-07-16T00:00:09Z",
        payload: {},
      } as Parameters<ReturnType<typeof store.getState>["applyEvent"]>[0]),
    );

    expect(store.getState().session.controlState).toBe("stalled");
    expect(details()).toBeNull();
    expect(document.activeElement).toBe(bar());
  });

  it("is not offered while the bar's Close the net? question stands", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const handle = createRef<MagicBarHandle>();
    const onDetails = vi.fn();
    renderPhoneBar(store, { ref: handle, onDetails, api: fakeApi().asApi });
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    expect(details()).not.toBeNull();

    act(() => handle.current?.startAction("close-net"));

    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(details()).toBeNull();
    expect(onDetails).not.toHaveBeenCalled();
  });

  it("gives way under focus to the bar's Close the net? question, and stands again after Cancel", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    const handle = createRef<MagicBarHandle>();
    renderPhoneBar(store, { ref: handle, api: fakeApi().asApi });
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    act(() => details()?.focus());
    expect(document.activeElement).toBe(details());

    act(() => handle.current?.startAction("close-net"));

    expect(details()).toBeNull();
    expect(screen.getByRole("alertdialog").contains(document.activeElement)).toBe(true);
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    // Its line is still the one channel 1 shows, so the offer stands again.
    expect(details()).not.toBeNull();
    expect(document.activeElement).toBe(bar());
  });

  it("passes axe with the button shown", async () => {
    setWidth(375);
    const user = userEvent.setup();
    const store = seededStore();
    vi.stubGlobal("fetch", vi.fn(() => Promise.resolve(jsonResponse(201, summary()))));
    renderPhoneBar(store);
    await checkIn(user, "K2ABC");
    echo(store, 2, uuid(0x99), "K2ABC", 1);
    expect(details()).not.toBeNull();

    await expectNoAxeViolations(document.body);
  });
});

describe("MagicBar — what a close would lose", () => {
  it("reads back the input's text, then the typed Report and Relayed by, joined by single spaces", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const handle = createRef<MagicBarHandle>();
    renderBar(store, { ref: handle });
    await user.type(bar(), "K1ABC");
    const [, report, relayedBy] = [...screen.getByRole("form").querySelectorAll<HTMLElement>("input[type='text']")];
    await user.type(report as HTMLElement, "59");
    await user.type(relayedBy as HTMLElement, "W9RLY");

    expect(handle.current?.unsentText()).toBe("K1ABC 59 W9RLY");
  });

  it("trims each typed field before joining", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const handle = createRef<MagicBarHandle>();
    renderBar(store, { ref: handle });
    await user.type(bar(), "K1ABC");
    const [, report, relayedBy] = [...screen.getByRole("form").querySelectorAll<HTMLElement>("input[type='text']")];
    await user.type(report as HTMLElement, " 59 ");
    await user.type(relayedBy as HTMLElement, " W9RLY ");

    expect(handle.current?.unsentText()).toBe("K1ABC 59 W9RLY");
  });

  it("reads back the callsign and the Report at the phone width, dropping the Relayed by the phone never sends", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const handle = createRef<MagicBarHandle>();
    renderBar(store, { ref: handle });
    await user.type(bar(), "K1ABC");
    const [, report, relayedBy] = [...screen.getByRole("form").querySelectorAll<HTMLElement>("input[type='text']")];
    await user.type(report as HTMLElement, "59");
    await user.type(relayedBy as HTMLElement, "W9RLY");
    expect(handle.current?.unsentText()).toBe("K1ABC 59 W9RLY");

    act(() => {
      setWidth(375);
      window.dispatchEvent(new Event("resize"));
    });

    expect(bar()).toHaveValue("K1ABC");
    // What a phone commit would send: the Report still goes, the relay does not.
    expect(handle.current?.unsentText()).toBe("K1ABC 59");
  });

  it("reads back the callsign alone for a Relay, who sets no Report", async () => {
    const user = userEvent.setup();
    const store = seededStore({ viewerRole: "relay" });
    const handle = createRef<MagicBarHandle>();
    renderBar(store, { ref: handle });
    await user.type(bar(), "K1ABC");

    expect(handle.current?.unsentText()).toBe("K1ABC");
  });

  it("reads back the input alone when the fields are blank", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const handle = createRef<MagicBarHandle>();
    renderBar(store, { ref: handle });
    await user.type(bar(), "  K1ABC ");

    expect(handle.current?.unsentText()).toBe("K1ABC");
  });

  it("reads back nothing for an empty bar or a chained action in progress", async () => {
    const store = seededStore();
    const handle = createRef<MagicBarHandle>();
    renderBar(store, { ref: handle, api: fakeApi().asApi });
    expect(handle.current?.unsentText()).toBe("");
    act(() => handle.current?.startAction("change-frequency"));
    await waitFor(() => expect(document.querySelectorAll("[data-chain-chip]").length).toBeGreaterThan(0));
    const user = userEvent.setup();
    await user.type(bar(), "14");
    expect(bar()).toHaveValue("14");

    expect(handle.current?.unsentText()).toBe("");
  });

  it("reads back nothing for whitespace alone", async () => {
    const user = userEvent.setup();
    const store = seededStore();
    const handle = createRef<MagicBarHandle>();
    renderBar(store, { ref: handle });
    await user.type(bar(), "   ");

    expect(handle.current?.unsentText()).toBe("");
  });

  it("reads back nothing for a Report left typed once the input is empty", async () => {
    // Ruled 2026-12-06: the fields belong to the check-in being typed, so they are never shown alone.
    const user = userEvent.setup();
    const store = seededStore();
    const handle = createRef<MagicBarHandle>();
    renderBar(store, { ref: handle });
    await user.type(bar(), "K1ABC");
    const [, report] = [...screen.getByRole("form").querySelectorAll<HTMLElement>("input[type='text']")];
    await user.type(report as HTMLElement, "59");
    await user.clear(bar());
    expect(bar()).toHaveValue("");

    expect(handle.current?.unsentText()).toBe("");
  });
});
