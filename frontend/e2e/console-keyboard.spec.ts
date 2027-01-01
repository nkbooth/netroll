// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Locator, Page, Route, WebSocketRoute } from "@playwright/test";

import { axeViolations } from "./support/axe";

/**
 * The console run from the keyboard in a real browser: the tab order, the
 * roster grid's keys beside the strip's and the bar's, a held `w`, focus that
 * stays put while rows move, the card layout on a phone, and axe. jsdom has no
 * layout, no real focus order and no key repeat, so these are the claims only a
 * browser can check. The transport is mocked at the browser boundary, as in
 * `now-working-strip.spec.ts`; a small model stands in for the server's fold.
 */

const SESSION_ID = "00000000-0000-0000-0000-0000000000e5";
const id = (n: number): string => `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;
const W1AW = id(0x2a);
const W1AX = id(0x2b);
const N1CCK = id(0x2c);
const K2ABC = id(0x2d);

const hf = {
  id: "00000000-0000-0000-0000-000000001604",
  position: 0,
  kind: "hf",
  plannedFrequencyHz: 14_230_000,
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

type Outcome = "none" | "worked" | "no-answer";

interface Station {
  readonly checkInId: string;
  readonly callsign: string;
  outcome: Outcome;
}

/** The server's fold, as much of it as these flows reach. */
interface Model {
  roster: Station[];
  working: string | null;
  round: number;
  seq: number;
  rollSeq: number;
  orderMode: "manual" | "worked-sink";
}

function row(station: Station) {
  return {
    checkInId: station.checkInId,
    callsign: station.callsign,
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: "00000000-0000-0000-0000-0000000000c8",
    source: "staff",
    staying: "in-and-out",
    precedence: "routine",
    worked: station.outcome === "worked",
    outcome: station.outcome,
    attempts: station.outcome === "no-answer" ? 1 : 0,
    outcomeHistory: [],
    version: 1,
    corrections: [],
  };
}

function nextOf(model: Model): string | null {
  const from = model.roster.findIndex((station) => station.checkInId === model.working);
  return (
    model.roster.slice(from + 1).find((station) => station.outcome === "none" && station.checkInId !== model.working)
      ?.checkInId ?? null
  );
}

function summary(model: Model) {
  const next = nextOf(model);
  return {
    id: SESSION_ID,
    definitionId: "00000000-0000-0000-0000-000000000007",
    definitionVersion: 3,
    lifecycle: "live",
    connections: [hf],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: model.seq,
    participantCount: 0,
    workingCheckInId: model.working,
    netNote: null,
    controlState: "active",
    rosterOrderMode: model.orderMode,
    viewerRole: "net-control",
    round: model.round,
    rollSeq: model.rollSeq,
    orderSeq: 1,
    arranged: false,
    next,
    roundComplete: next === null && model.working === null,
    roster: model.roster.map(row),
    definition: { title: "Sunday Traffic Net", connections: [hf], netCategory: "traffic", netType: "open" },
  };
}

interface Console {
  readonly model: Model;
  readonly count: (path: string) => number;
  readonly send: (frame: Record<string, unknown>) => void;
  /** Check-in POSTs held unanswered, so the row stays pending. */
  readonly holdCheckIns: () => void;
}

const AT = "2026-07-16T00:05:00Z";

async function openConsole(page: Page, seed: Partial<Model> = {}): Promise<Console> {
  const model: Model = {
    roster: [
      { checkInId: W1AW, callsign: "W1AW", outcome: "none" },
      { checkInId: W1AX, callsign: "W1AX", outcome: "none" },
      { checkInId: N1CCK, callsign: "N1CCK", outcome: "none" },
      { checkInId: K2ABC, callsign: "K2ABC", outcome: "none" },
    ],
    working: W1AW,
    round: 1,
    seq: 1,
    rollSeq: 1,
    orderMode: "manual",
    ...seed,
  };
  const counts = new Map<string, number>();
  let socket: WebSocketRoute | null = null;
  let holding = false;
  const send = (frame: Record<string, unknown>): void => socket?.send(JSON.stringify(frame));
  const event = (kind: string, payload: Record<string, unknown>): void => {
    model.seq += 1;
    send({ type: "event", seq: model.seq, at: AT, kind, payload });
  };
  const nextFrame = (): void => {
    const next = nextOf(model);
    send({ type: "next", seq: model.seq, next, roundComplete: next === null && model.working === null });
  };
  const answer = (route: Route): Promise<void> =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(summary(model)) });
  const counted = (path: string, handle: (route: Route, body: Record<string, unknown>) => Promise<void>) =>
    page.route(new RegExp(`/api/net-sessions/[^/]+/${path}$`), (route) => {
      counts.set(path, (counts.get(path) ?? 0) + 1);
      return handle(route, JSON.parse(route.request().postData() ?? "{}") as Record<string, unknown>);
    });
  const setOutcome = (checkInId: string, outcome: Outcome): void => {
    const station = model.roster.find((entry) => entry.checkInId === checkInId);
    if (station !== undefined) {
      station.outcome = outcome;
    }
    event("station.outcome-set", { checkInId, outcome, attempts: outcome === "no-answer" ? 1 : 0 });
  };

  await page.route(/\/api\/net-sessions\/[^/]+$/, (route) => answer(route));
  await page.route(/\/api\/net-sessions\/[^/]+\/roles$/, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: "[]" }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/check-in-autofill/, (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ name: null, location: null, outcome: "not-found", source: null }),
    }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/check-ins\/[^/]+\/lock$/, (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" }),
    }),
  );
  await counted("check-ins", async (route, body) => {
    if (holding) {
      return;
    }
    const station: Station = { checkInId: id(0x100 + model.roster.length), callsign: String(body.callsign), outcome: "none" };
    model.roster.push(station);
    event("checkin.added", { checkInId: station.checkInId, callsign: station.callsign, clientEventId: body.clientEventId });
    await route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify(summary(model)) });
  });
  await counted("worked-station", async (route, body) => {
    const target = String(body.checkInId);
    const left = model.working;
    if (left !== null && left !== target) {
      const station = model.roster.find((entry) => entry.checkInId === left);
      if (station !== undefined) {
        station.outcome = "worked";
      }
    }
    model.working = target;
    event("station.worked-set", { checkInId: target });
    model.rollSeq = model.seq;
    nextFrame();
    await answer(route);
  });
  await counted("advance", async (route, body) => {
    if (body.from !== null) {
      setOutcome(String(body.from), body.outcome as Outcome);
    }
    model.working = (body.to as string | null) ?? null;
    event("cursor.moved", { checkInId: model.working });
    model.rollSeq = model.seq;
    nextFrame();
    await answer(route);
  });
  await counted("back", async (route, body) => {
    const restore = body.restore as { outcome: Outcome };
    setOutcome(String(body.to), restore.outcome);
    model.working = String(body.to);
    event("cursor.moved", { checkInId: model.working });
    model.rollSeq = model.seq;
    nextFrame();
    await answer(route);
  });
  await counted("start-round", async (route) => {
    model.round += 1;
    for (const station of model.roster) {
      station.outcome = "none";
    }
    model.working = null;
    event("round.started", { round: model.round });
    model.rollSeq = model.seq;
    nextFrame();
    await answer(route);
  });
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/ws/, (ws) => {
    socket = ws;
    ws.send(JSON.stringify({ type: "snapshot", session: summary(model) }));
  });
  await page.goto(`/net-sessions/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", "live");
  return {
    model,
    count: (path) => counts.get(path) ?? 0,
    send,
    holdCheckIns: () => {
      holding = true;
    },
  };
}

const grid = (page: Page): Locator => page.getByRole("grid");
const stationCell = (page: Page, key: string): Locator =>
  grid(page).locator(`[data-grid-row="${key}"][data-grid-column="1"]`);
const strip = (page: Page): Locator => page.locator("[data-now-working-strip]");
const toolbarItem = (page: Page, name: string): Locator => page.locator(`[data-strip-item='${name}']`);
const bar = (page: Page): Locator => page.getByRole("form", { name: /check in or run an action/i }).getByRole("combobox");

/** Where focus is, as a short label: the strip toolbar, the bar, the grid, or elsewhere. */
async function focusZone(page: Page): Promise<string> {
  return page.evaluate(() => {
    const active = document.activeElement;
    if (active === null || active === document.body) {
      return "body";
    }
    if (active.closest("[data-strip-toolbar]") !== null) {
      return "toolbar";
    }
    if (active.getAttribute("role") === "combobox") {
      return "bar";
    }
    if (active.closest("[role='grid']") !== null) {
      return `grid:${active.getAttribute("data-grid-row")}:${active.getAttribute("data-grid-column")}`;
    }
    return "other";
  });
}

test("Tab goes strip toolbar, bar, grid, one stop each, and enters the grid on the current row's Station cell", async ({
  page,
}) => {
  await openConsole(page);
  await toolbarItem(page, "heard").focus();
  const stops: string[] = [await focusZone(page)];
  for (let press = 0; press < 40; press += 1) {
    await page.keyboard.press("Tab");
    const zone = await focusZone(page);
    stops.push(zone);
    if (zone.startsWith("grid")) {
      await page.keyboard.press("Tab");
      stops.push(await focusZone(page));
      break;
    }
  }
  // Nothing sits between them: one stop each, in this order.
  expect(stops.slice(0, 3)).toEqual(["toolbar", "bar", `grid:${W1AX}:1`]);
  expect(stops.at(-1)?.startsWith("grid")).toBe(false);
});

test("check in, Go to, then ↓ w sets working and focus lands on the next row", async ({ page }) => {
  const console = await openConsole(page);
  await page.keyboard.press("/");
  await expect(bar(page)).toBeFocused();
  await page.keyboard.type("K9NEW");
  await page.keyboard.press("Enter");
  await expect(grid(page).locator("[data-callsign]", { hasText: "K9NEW" })).toBeVisible();
  await expect(grid(page).locator("[data-state='pending']")).toHaveCount(0);

  await page.keyboard.type("N1CCK");
  await page.keyboard.press("Enter");
  await expect(stationCell(page, N1CCK)).toBeFocused();

  await page.keyboard.press("ArrowDown");
  await expect(stationCell(page, K2ABC)).toBeFocused();
  await page.keyboard.press("w");
  await expect.poll(() => console.count("worked-station")).toBe(1);
  await expect(strip(page)).toHaveAttribute("data-working-key", K2ABC);
  await expect(stationCell(page, K2ABC)).toHaveCount(0);
  await expect(grid(page).locator(":focus")).toHaveAttribute("data-grid-row", console.model.roster[4].checkInId);
});

test("the strip's Enter, x and Backspace still run the roll call with the grid present", async ({ page }) => {
  const console = await openConsole(page);
  const said = strip(page).locator("[data-decision-status]");
  // One decision in flight: each key waits for the last to land (channel 1 says so).
  const decide = async (key: string, working: string): Promise<void> => {
    const before = (await said.textContent()) ?? "";
    await page.keyboard.press(key);
    await expect(strip(page)).toHaveAttribute("data-working-key", working);
    await expect(said).not.toHaveText(before);
  };
  await toolbarItem(page, "heard").focus();
  await decide("Enter", W1AX);
  await decide("x", N1CCK);
  await decide("Backspace", W1AX);

  expect(console.count("advance")).toBe(2);
  expect(console.count("back")).toBe(1);
  await expect(toolbarItem(page, "heard")).toBeFocused();
});

test("Start round runs from the strip's Enter when the round is complete", async ({ page }) => {
  const console = await openConsole(page, {
    working: null,
    roster: [
      { checkInId: W1AW, callsign: "W1AW", outcome: "worked" },
      { checkInId: W1AX, callsign: "W1AX", outcome: "worked" },
    ],
  });
  await toolbarItem(page, "start-round").focus();
  await page.keyboard.press("Enter");
  await expect.poll(() => console.count("start-round")).toBe(1);
  await expect(strip(page)).toHaveAttribute("data-round", "2");
});

test("t opens a chooser and Tab closes it, focus moving on", async ({ page }) => {
  await openConsole(page);
  await toolbarItem(page, "heard").focus();
  await page.keyboard.press("t");
  const spin = strip(page).getByRole("spinbutton");
  await expect(spin).toBeFocused();
  await page.keyboard.press("Tab");

  await expect(spin).toHaveCount(0);
  await expect(toolbarItem(page, "traffic")).toHaveAttribute("aria-expanded", "false");
  expect(await focusZone(page)).not.toBe("body");
});

test("Enter on a grid cell opens the detail modal and Esc returns focus to that cell", async ({ page }) => {
  await openConsole(page);
  const cell = grid(page).locator(`[data-grid-row="${N1CCK}"][data-grid-column="4"]`);
  await cell.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.keyboard.press("Escape");

  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(cell).toBeFocused();
});

test("a held w sends one worked-station request", async ({ page }) => {
  const console = await openConsole(page);
  const said = strip(page).locator("[data-decision-status]");
  await stationCell(page, N1CCK).focus();
  await page.keyboard.down("w");
  await expect.poll(() => console.count("worked-station")).toBe(1);
  // Land the first, so only the key guard stops the repeat walking on to the
  // row focus moved to.
  await expect(strip(page)).toHaveAttribute("data-working-key", N1CCK);
  await expect(said).not.toHaveText("");
  await expect(stationCell(page, K2ABC)).toBeFocused();
  await page.keyboard.down("w");
  await page.keyboard.down("w");
  await page.keyboard.up("w");

  await page.waitForTimeout(200);
  expect(console.count("worked-station")).toBe(1);
});

test("a held n focuses the bar once and types nothing into it", async ({ page }) => {
  await openConsole(page);
  await stationCell(page, W1AX).focus();
  await page.keyboard.down("n");
  await expect(bar(page)).toBeFocused();
  await page.keyboard.down("n");
  await page.keyboard.down("n");
  await page.keyboard.down("n");
  await page.keyboard.up("n");

  await expect(bar(page)).toHaveValue("");
  await page.keyboard.press("n");
  await expect(bar(page)).toHaveValue("n");
});

test("Go to on the working station focuses the strip's Heard, next, where w sends nothing", async ({ page }) => {
  const console = await openConsole(page);
  await page.keyboard.press("/");
  await expect(bar(page)).toBeFocused();
  await page.keyboard.type("W1AW");
  await page.keyboard.press("Enter");

  await expect(toolbarItem(page, "heard")).toBeFocused();
  await page.keyboard.press("w");
  await page.waitForTimeout(200);
  expect(console.count("worked-station")).toBe(0);
  await expect(strip(page)).toHaveAttribute("data-working-key", W1AW);
});

test("another console's check-in placed above the current row moves neither focus nor the cell out of view", async ({
  page,
}) => {
  const console = await openConsole(page);
  const cell = stationCell(page, K2ABC);
  await cell.focus();
  await page.evaluate(() => {
    (window as unknown as { focusedBefore: Element | null }).focusedBefore = document.activeElement;
  });
  const added = id(0x1ff);
  console.model.seq += 1;
  console.send({
    type: "event",
    seq: console.model.seq,
    at: AT,
    kind: "checkin.added",
    payload: { checkInId: added, callsign: "AA1NEW" },
  });
  console.model.seq += 1;
  console.send({
    type: "event",
    seq: console.model.seq,
    at: AT,
    kind: "roster.reordered",
    payload: { order: [added, W1AW, W1AX, N1CCK, K2ABC] },
  });
  await expect(grid(page).locator("[data-callsign]").first()).toHaveText("AA1NEW");

  expect(
    await page.evaluate(
      () => document.activeElement === (window as unknown as { focusedBefore: Element | null }).focusedBefore,
    ),
  ).toBe(true);
  await expect(cell).toBeInViewport();
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 375, height: 667 } });

  test("the grid's rows are cards, the page does not scroll sideways, and a worked card shows its State word", async ({
    page,
  }) => {
    await openConsole(page, {
      roster: [
        { checkInId: W1AW, callsign: "W1AW", outcome: "none" },
        { checkInId: W1AX, callsign: "W1AX", outcome: "worked" },
        { checkInId: N1CCK, callsign: "N1CCK", outcome: "none" },
      ],
    });
    const workedRow = grid(page).locator("[role='row'][data-state='worked']");
    expect(await workedRow.evaluate((element) => getComputedStyle(element).display)).toBe("flex");
    await expect(workedRow.locator("td[data-state='worked']")).toBeVisible();
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
    ).toBe(true);
  });
});

test("the console passes axe with the worked group open, a row held and a pending row", async ({
  page,
}) => {
  const console = await openConsole(page, {
    orderMode: "worked-sink",
    working: null,
    roster: [
      { checkInId: W1AW, callsign: "W1AW", outcome: "worked" },
      { checkInId: W1AX, callsign: "W1AX", outcome: "none" },
      { checkInId: N1CCK, callsign: "N1CCK", outcome: "none" },
    ],
  });
  console.send({ type: "lock", checkInId: N1CCK, holderCallsign: "KC1ABC", expiresAt: "2099-01-01T00:00:00Z" });
  await expect(grid(page).locator("[role='row'][data-state='editing']")).toHaveCount(1);
  console.holdCheckIns();
  await page.keyboard.press("/");
  await page.keyboard.type("K9NEW");
  await page.keyboard.press("Enter");
  await expect(grid(page).locator("[role='row'][data-state='pending']")).toHaveCount(1);
  await grid(page).getByRole("button", { expanded: false }).focus();
  await page.keyboard.press("Enter");
  await expect(grid(page).getByRole("button", { expanded: true })).toBeVisible();

  expect(await axeViolations(page, "main")).toEqual([]);
});

test("the console passes axe with a strip chooser open", async ({ page }) => {
  await openConsole(page);
  await toolbarItem(page, "heard").focus();
  await page.keyboard.press("p");
  await expect(page.getByRole("menu")).toBeVisible();

  expect(await axeViolations(page, "main")).toEqual([]);
});
