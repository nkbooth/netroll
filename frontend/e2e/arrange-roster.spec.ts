// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Locator, Page, Route, WebSocketRoute } from "@playwright/test";

import { REQUEST_TIMEOUT_MS } from "../src/api/client";
import { axeViolations } from "./support/axe";

/**
 * Net control arranging the roster in a real browser: the handle as the `#`
 * cell, `Alt+↓`, Move station… from the handle, a mouse drag with its drop line,
 * a refused order, the arranged heading's tab stop, phone cards and axe. jsdom
 * has no layout, no pointer geometry and no tab order, so these are the claims
 * only a browser can check. The transport is mocked at the browser boundary, as
 * in `console-keyboard.spec.ts`; a small model stands in for the server's fold.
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

type Outcome = "none" | "worked";

interface Station {
  readonly checkInId: string;
  readonly callsign: string;
  readonly outcome: Outcome;
}

/** The server's fold, as much of it as arranging reaches. */
interface Model {
  roster: Station[];
  working: string | null;
  seq: number;
  orderSeq: number;
  arranged: boolean;
  orderMode: "manual" | "worked-sink";
  /** Answer the next roster-order PUT with 409 stale-order. */
  refuseNext: boolean;
  /** The order another console set, which made that PUT stale; the refetch shows it. */
  orderBehindRefusal: readonly string[] | null;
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
    attempts: 0,
    outcomeHistory: [],
    version: 1,
    corrections: [],
  };
}

function summary(model: Model) {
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
    round: 1,
    rollSeq: 1,
    orderSeq: model.orderSeq,
    arranged: model.arranged,
    next: null,
    roundComplete: false,
    roster: model.roster.map(row),
    definition: { title: "Sunday Traffic Net", connections: [hf], netCategory: "traffic", netType: "open" },
  };
}

interface Console {
  readonly model: Model;
  readonly count: (path: string) => number;
  readonly bodies: () => readonly Record<string, unknown>[];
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
    seq: 1,
    orderSeq: 1,
    arranged: false,
    orderMode: "manual",
    refuseNext: false,
    orderBehindRefusal: null,
    ...seed,
  };
  const counts = new Map<string, number>();
  const bodies: Record<string, unknown>[] = [];
  let socket: WebSocketRoute | null = null;
  const bump = (path: string): void => {
    counts.set(path, (counts.get(path) ?? 0) + 1);
  };
  const answer = (route: Route): Promise<void> =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(summary(model)) });

  await page.route(/\/api\/net-sessions\/[^/]+$/, (route) => {
    bump("summary");
    return answer(route);
  });
  await page.route(/\/api\/net-sessions\/[^/]+\/roles$/, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: "[]" }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/roster-order$/, async (route) => {
    bump("roster-order");
    const body = JSON.parse(route.request().postData() ?? "{}") as { order: string[] };
    bodies.push(body);
    if (model.refuseNext) {
      model.refuseNext = false;
      if (model.orderBehindRefusal !== null) {
        model.roster = model.orderBehindRefusal.map(
          (key) => model.roster.find((station) => station.checkInId === key) as Station,
        );
        model.seq += 1;
        model.orderSeq = model.seq;
        model.arranged = true;
      }
      await route.fulfill({
        status: 409,
        contentType: "application/problem+json",
        body: JSON.stringify({ type: "/errors/stale-order", title: "Stale order", status: 409 }),
      });
      return;
    }
    model.roster = body.order.map((key) => model.roster.find((station) => station.checkInId === key) as Station);
    model.seq += 1;
    model.orderSeq = model.seq;
    model.arranged = true;
    socket?.send(
      JSON.stringify({
        type: "event",
        seq: model.seq,
        at: AT,
        kind: "roster.arranged",
        payload: { order: body.order, arranged: true },
      }),
    );
    await answer(route);
  });
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/ws/, (ws) => {
    socket = ws;
    ws.send(JSON.stringify({ type: "snapshot", session: summary(model) }));
  });
  await page.goto(`/net-sessions/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", "live");
  return { model, count: (path) => counts.get(path) ?? 0, bodies: () => bodies };
}

const grid = (page: Page): Locator => page.getByRole("grid");
const stationCell = (page: Page, key: string): Locator =>
  grid(page).locator(`[data-grid-row="${key}"][data-grid-column="1"]`);
const handle = (page: Page, key: string): Locator => grid(page).locator(`[data-move-handle][data-grid-row="${key}"]`);
const callsigns = (page: Page): Promise<string[]> => grid(page).locator("[data-callsign]").allTextContents();
const bar = (page: Page): Locator => page.getByRole("form", { name: /check in or run an action/i }).getByRole("combobox");
const said = (page: Page): Locator => page.locator("[data-now-working-strip] [data-decision-status]");

/** A box's centre, as page coordinates. */
async function centre(locator: Locator): Promise<{ x: number; y: number }> {
  const box = await locator.boundingBox();
  if (box === null) {
    throw new Error("no box");
  }
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

test("Alt+↓ from the handle draws the row one place down at once and sends one PUT of the base order", async ({
  page,
}) => {
  const console = await openConsole(page);
  await stationCell(page, W1AX).focus();
  await page.keyboard.press("ArrowLeft");
  const moved = handle(page, W1AX);
  await expect(moved).toBeFocused();
  await expect(moved).toHaveAccessibleName("Move W1AX");
  await expect(moved).toHaveAttribute("aria-keyshortcuts", "Alt+ArrowUp Alt+ArrowDown");

  await page.keyboard.press("Alt+ArrowDown");

  expect(await callsigns(page)).toEqual(["N1CCK", "W1AX", "K2ABC"]);
  expect(console.count("roster-order")).toBe(0);
  await expect.poll(() => console.count("roster-order")).toBe(1);
  // The working station keeps its place; only the moved station crosses a neighbour.
  expect(console.bodies()).toEqual([{ order: [W1AW, N1CCK, W1AX, K2ABC], expectedOrderSeq: 1 }]);
  await expect(moved).toBeFocused();
  await expect(said(page)).not.toHaveText("");
  await page.waitForTimeout(700);
  expect(console.count("roster-order")).toBe(1);
});

test("Enter on the handle opens Move station… in the bar; Esc Esc hands focus back; To bottom sends one PUT", async ({
  page,
}) => {
  const console = await openConsole(page);
  const moving = handle(page, W1AX);
  await moving.focus();
  await page.keyboard.press("Enter");
  await expect(bar(page)).toBeFocused();
  await expect(page.locator("[data-chain-chip]")).toHaveCount(2);
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await expect(moving).toBeFocused();

  await page.keyboard.press("Enter");
  await page.keyboard.type("to b");
  await page.keyboard.press("Enter");
  await expect.poll(() => console.count("roster-order")).toBe(1);
  expect(console.bodies()[0]).toEqual({ order: [W1AW, N1CCK, K2ABC, W1AX], expectedOrderSeq: 1 });
  await expect(moving).toBeFocused();
});

test("a mouse drag shows the drop line, sends at once on release and lands the row there", async ({ page }) => {
  const console = await openConsole(page);
  const from = await centre(handle(page, W1AX));
  const below = await grid(page).locator(`[data-row-key="${K2ABC}"]`).boundingBox();
  if (below === null) {
    throw new Error("no row");
  }
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  for (const step of [6, 20, 40]) {
    await page.mouse.move(from.x, from.y + step);
  }
  await page.mouse.move(from.x, below.y + below.height * 0.75);
  await expect(page.locator("[data-drop-line]")).toBeVisible();
  await expect(grid(page).locator("[data-lifted]")).toHaveCount(1);
  await page.mouse.up();

  await expect.poll(() => console.count("roster-order")).toBe(1);
  expect(console.bodies()[0]).toEqual({ order: [W1AW, N1CCK, K2ABC, W1AX], expectedOrderSeq: 1 });
  await expect(page.locator("[data-drop-line]")).toHaveCount(0);
  expect(await callsigns(page)).toEqual(["N1CCK", "K2ABC", "W1AX"]);
  // The release's click is not an activation, and focus stays with the row that moved.
  await expect(page.locator("[data-chain-chip]")).toHaveCount(0);
  await expect(handle(page, W1AX)).toBeFocused();
});

test("Esc during a lift cancels it: the release sends nothing and opens nothing", async ({ page }) => {
  const console = await openConsole(page);
  const from = await centre(handle(page, W1AX));
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(from.x, from.y + 10);
  await page.mouse.move(from.x, from.y + 60);
  await expect(grid(page).locator("[data-lifted]")).toHaveCount(1);

  await page.keyboard.press("Escape");
  await expect(grid(page).locator("[data-lifted]")).toHaveCount(0);
  await page.mouse.up();

  await expect(handle(page, W1AX)).toBeFocused();
  await expect(page.locator("[data-chain-chip]")).toHaveCount(0);
  await expect(bar(page)).not.toBeFocused();
  expect(await callsigns(page)).toEqual(["W1AX", "N1CCK", "K2ABC"]);
  await page.waitForTimeout(700);
  expect(console.count("roster-order")).toBe(0);
});

test("a drag from the waiting stations onto the worked group draws no line and sends nothing", async ({ page }) => {
  const console = await openConsole(page, {
    orderMode: "worked-sink",
    working: null,
    roster: [
      { checkInId: W1AW, callsign: "W1AW", outcome: "worked" },
      { checkInId: W1AX, callsign: "W1AX", outcome: "none" },
      { checkInId: N1CCK, callsign: "N1CCK", outcome: "none" },
      { checkInId: K2ABC, callsign: "K2ABC", outcome: "worked" },
    ],
  });
  await grid(page).getByRole("button", { expanded: false }).click();
  const from = await centre(handle(page, W1AX));
  const worked = await grid(page).locator(`[data-row-key="${K2ABC}"]`).boundingBox();
  if (worked === null) {
    throw new Error("no row");
  }
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(from.x, from.y + 10);
  await page.mouse.move(from.x, worked.y + worked.height / 2);
  await expect(grid(page).locator("[data-lifted]")).toHaveCount(1);
  await expect(page.locator("[data-drop-line]")).toHaveCount(0);
  await page.mouse.up();

  await page.waitForTimeout(700);
  expect(console.count("roster-order")).toBe(0);
});

test("a refused order refetches the summary, shows the server's order and sends nothing again", async ({ page }) => {
  // Another console put K2ABC first: neither this console's move nor the order it started from.
  const console = await openConsole(page, { refuseNext: true, orderBehindRefusal: [W1AW, K2ABC, W1AX, N1CCK] });
  const summariesBefore = console.count("summary");
  await stationCell(page, W1AX).focus();
  await page.keyboard.press("Alt+ArrowDown");
  await expect.poll(() => callsigns(page)).toEqual(["N1CCK", "W1AX", "K2ABC"]);
  const moveLine = await said(page).textContent();

  await expect.poll(() => console.count("roster-order")).toBe(1);
  await expect.poll(() => console.count("summary")).toBe(summariesBefore + 1);
  await expect.poll(() => callsigns(page)).toEqual(["K2ABC", "W1AX", "N1CCK"]);
  await expect(page.locator("h2[data-arranged]")).toHaveAttribute("data-arranged", "true");
  // The refusal took the move's line.
  await expect(said(page)).not.toHaveText(moveLine ?? "");
  await expect(said(page)).not.toHaveText("");
  await page.waitForTimeout(700);
  expect(console.count("roster-order")).toBe(1);
});

test("a PUT that never answers is aborted at the bound, and the next move is sent", async ({ page }) => {
  // Every unit test stubs fetch; only a real browser shows the signal reaches the request.
  await page.clock.install();
  const console = await openConsole(page);
  const hung: string[] = [];
  const aborted: string[] = [];
  const hang = (route: Route): void => {
    hung.push(route.request().url());
  };
  await page.route(/\/api\/net-sessions\/[^/]+\/roster-order$/, hang);
  page.on("requestfailed", (request) => {
    if (request.url().endsWith("/roster-order")) {
      aborted.push(request.failure()?.errorText ?? "");
    }
  });

  await stationCell(page, W1AX).focus();
  await page.keyboard.press("Alt+ArrowDown");
  await expect.poll(() => hung.length).toBe(1);
  const moveLine = await said(page).textContent();
  expect(aborted).toEqual([]);

  await page.clock.runFor(REQUEST_TIMEOUT_MS);

  await expect.poll(() => aborted.length).toBe(1);
  await expect(said(page)).not.toHaveText(moveLine ?? "");
  await page.unroute(/\/api\/net-sessions\/[^/]+\/roster-order$/, hang);
  expect(console.count("roster-order")).toBe(0);
  await stationCell(page, W1AX).focus();
  await page.keyboard.press("Alt+ArrowDown");
  await expect.poll(() => console.count("roster-order")).toBe(1);
});

test("an arranged roster says so in its heading, and its i is one tab stop between the bar and the grid", async ({
  page,
}) => {
  await openConsole(page, { arranged: true });
  const heading = page.locator("h2[data-arranged]");
  await expect(heading).toHaveAttribute("data-arranged", "true");
  const info = page.getByRole("button", { name: "About the arranged order" });

  await bar(page).focus();
  await page.keyboard.press("Tab");
  await expect(info).toBeFocused();
  await expect(page.getByRole("tooltip")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await page.keyboard.press("Tab");
  await expect(stationCell(page, W1AX)).toBeFocused();
});

test("an unarranged roster puts nothing between the bar and the grid", async ({ page }) => {
  await openConsole(page);
  await expect(page.locator("h2[data-arranged]")).toHaveAttribute("data-arranged", "false");
  await bar(page).focus();
  await page.keyboard.press("Tab");
  await expect(stationCell(page, W1AX)).toBeFocused();
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 375, height: 667 }, hasTouch: true, isMobile: true });

  test("each card leads with a 44px handle and the page does not scroll sideways", async ({ page }) => {
    await openConsole(page);
    for (const key of [W1AX, N1CCK, K2ABC]) {
      const box = await handle(page, key).boundingBox();
      const callsign = await grid(page).locator(`[data-row-key="${key}"] [data-callsign]`).boundingBox();
      if (box === null || callsign === null) {
        throw new Error("no box");
      }
      expect(box.width).toBeGreaterThanOrEqual(44);
      expect(box.height).toBeGreaterThanOrEqual(44);
      // Leads the card: above the callsign's line, or before it on the same line.
      expect(box.y < callsign.y || box.x < callsign.x).toBe(true);
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  });
});

test("the console passes axe with handles drawn, a row lifted, and the arranged heading's tooltip open", async ({
  page,
}) => {
  await openConsole(page, { arranged: true });
  expect(await axeViolations(page, "main")).toEqual([]);

  const from = await centre(handle(page, W1AX));
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(from.x, from.y + 10);
  await page.mouse.move(from.x, from.y + 50);
  await expect(grid(page).locator("[data-lifted]")).toHaveCount(1);
  expect(await axeViolations(page, "main")).toEqual([]);
  await page.keyboard.press("Escape");
  await page.mouse.up();

  await page.getByRole("button", { name: "About the arranged order" }).focus();
  await expect(page.getByRole("tooltip")).toBeVisible();
  expect(await axeViolations(page, "main")).toEqual([]);
});
