// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Locator, Page, Route, WebSocketRoute } from "@playwright/test";

import { axeViolations } from "./support/axe";

/**
 * The Session menu and the one-line header in a real browser: the menu's keys
 * and where focus goes, actions started from it and from a pill, the header's
 * line at desktop width and the menu inside a phone's viewport, the console's
 * tab order, and axe with no exclusions. Keyboard only, except where a pointer
 * path is the thing tested. The transport is mocked at the browser boundary,
 * as in `console-keyboard.spec.ts`.
 */

const SESSION_ID = "00000000-0000-0000-0000-0000000000e7";
const id = (n: number): string => `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;
const W1AW = id(0x2a);
const W1AX = id(0x2b);
const N1CCK = id(0x2c);
const HF_ID = "00000000-0000-0000-0000-000000001604";
const AT = "2026-07-16T00:05:00Z";

const hf = {
  id: HF_ID,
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

interface Model {
  working: string | null;
  seq: number;
  controlState: "active" | "stalled";
  frequencyHz: number;
}

function summary(model: Model) {
  const roster = [W1AW, W1AX, N1CCK].map((checkInId, index) => ({
    checkInId,
    callsign: ["W1AW", "W1AX", "N1CCK"][index],
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: "00000000-0000-0000-0000-0000000000c8",
    source: "staff",
    staying: "in-and-out",
    precedence: "routine",
    worked: false,
    outcome: "none",
    attempts: 0,
    outcomeHistory: [],
    version: 1,
    corrections: [],
  }));
  return {
    id: SESSION_ID,
    definitionId: "00000000-0000-0000-0000-000000000007",
    definitionVersion: 3,
    lifecycle: "live",
    connections: [{ ...hf, plannedFrequencyHz: model.frequencyHz }],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: model.seq,
    participantCount: 0,
    workingCheckInId: model.working,
    netNote: null,
    controlState: model.controlState,
    rosterOrderMode: "manual",
    viewerRole: "net-control",
    round: 1,
    rollSeq: 1,
    orderSeq: 1,
    arranged: false,
    next: W1AX,
    roundComplete: false,
    roster,
    definition: { title: "Sunday Traffic Net", connections: [hf], netCategory: "traffic", netType: "open" },
  };
}

interface Console {
  readonly model: Model;
  readonly count: (path: string) => number;
  readonly bodies: (path: string) => Record<string, unknown>[];
}

async function openConsole(page: Page, seed: Partial<Model> = {}): Promise<Console> {
  const model: Model = { working: W1AW, seq: 1, controlState: "active", frequencyHz: 14_230_000, ...seed };
  const calls = new Map<string, Record<string, unknown>[]>();
  let socket: WebSocketRoute | null = null;
  const answer = (route: Route): Promise<void> =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(summary(model)) });
  const counted = (path: string, handle: (route: Route, body: Record<string, unknown>) => Promise<void>) =>
    page.route(new RegExp(`/api/net-sessions/[^/]+/${path}$`), (route) => {
      const body = JSON.parse(route.request().postData() ?? "{}") as Record<string, unknown>;
      calls.set(path, [...(calls.get(path) ?? []), body]);
      return handle(route, body);
    });

  await page.route(/\/api\/net-sessions\/[^/]+$/, (route) => answer(route));
  await page.route(/\/api\/net-sessions\/[^/]+\/roles$/, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: "[]" }),
  );
  await counted("reorder", (route) => answer(route));
  await counted("frequency", async (route, body) => {
    model.frequencyHz = Math.round(Number(body.operatingFrequency) * 1_000_000);
    model.seq += 1;
    socket?.send(
      JSON.stringify({
        type: "event",
        seq: model.seq,
        at: AT,
        kind: "frequency.changed",
        payload: { connectionId: HF_ID, operatingFrequencyHz: model.frequencyHz },
      }),
    );
    await answer(route);
  });
  await counted("close", (route) => answer(route));
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/ws/, (ws) => {
    socket = ws;
    ws.send(JSON.stringify({ type: "snapshot", session: summary(model) }));
  });
  await page.goto(`/net-sessions/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", /live|net-paused/);
  return {
    model,
    count: (path) => calls.get(path)?.length ?? 0,
    bodies: (path) => calls.get(path) ?? [],
  };
}

const trigger = (page: Page): Locator => page.getByRole("button", { name: "Session", exact: true });
const menu = (page: Page): Locator => page.getByRole("menu");
const pill = (page: Page): Locator => page.locator(`button[data-freq-pill="${HF_ID}"]`);
const bar = (page: Page): Locator => page.getByRole("form", { name: /check in or run an action/i }).getByRole("combobox");
const focusedItem = (page: Page): Promise<string | null> =>
  page.evaluate(() => document.activeElement?.getAttribute("data-menu-item") ?? null);

/** Tabs from the breadcrumb's first link until `target` has focus, or fails. */
async function tabTo(page: Page, target: Locator): Promise<void> {
  await page.getByRole("navigation", { name: /breadcrumb/i }).getByRole("link").first().focus();
  for (let press = 0; press < 20; press += 1) {
    if (await target.evaluate((element) => element === document.activeElement)) {
      return;
    }
    await page.keyboard.press("Tab");
  }
  await expect(target).toBeFocused();
}

/** Where focus is, as a short label. */
async function focusZone(page: Page): Promise<string> {
  return page.evaluate(() => {
    const active = document.activeElement;
    if (active === null || active === document.body) {
      return "body";
    }
    if (active.closest("nav[aria-label='Breadcrumb']") !== null) {
      return "breadcrumb";
    }
    if (active.getAttribute("type") === "checkbox") {
      return "legend";
    }
    if (active.hasAttribute("data-freq-pill")) {
      return "pill";
    }
    if (active.closest("[data-session-menu]") !== null) {
      return "session";
    }
    if (active.closest("[data-strip-toolbar]") !== null) {
      return "toolbar";
    }
    if (active.getAttribute("role") === "combobox") {
      return "bar";
    }
    if (active.closest("[role='grid']") !== null) {
      return "grid";
    }
    return `other:${active.tagName}`;
  });
}

test("the menu opens from Tab and Enter on its first item, moves with ↓ ↑ Home End and a letter, and Esc returns to the trigger", async ({
  page,
}) => {
  await openConsole(page);
  await tabTo(page, trigger(page));
  await page.keyboard.press("Enter");
  await expect(menu(page)).toBeVisible();
  expect(await focusedItem(page)).toBe("take-check-ins-on");

  await page.keyboard.press("ArrowDown");
  expect(await focusedItem(page)).toBe("change-frequency");
  await page.keyboard.press("ArrowUp");
  expect(await focusedItem(page)).toBe("take-check-ins-on");
  await page.keyboard.press("End");
  expect(await focusedItem(page)).toBe("announcements-off");
  await page.keyboard.press("Home");
  expect(await focusedItem(page)).toBe("take-check-ins-on");
  await page.keyboard.press("r");
  expect(await focusedItem(page)).toBe("revoke-role");

  await page.keyboard.press("Escape");
  await expect(menu(page)).toHaveCount(0);
  await expect(trigger(page)).toBeFocused();
  await expect(trigger(page)).toHaveAttribute("aria-expanded", "false");
});

test("Tab from an open menu closes it and moves on to the strip toolbar", async ({ page }) => {
  await openConsole(page);
  await tabTo(page, trigger(page));
  await page.keyboard.press("ArrowDown");
  await expect(menu(page)).toBeVisible();
  await page.keyboard.press("Tab");

  await expect(menu(page)).toHaveCount(0);
  expect(await focusZone(page)).toBe("toolbar");
});

test("Reorder by precedence from the menu sends one request and focus returns to the trigger", async ({ page }) => {
  const console = await openConsole(page);
  await tabTo(page, trigger(page));
  await page.keyboard.press("Enter");
  // Revoke role…, Remove station…, then Reorder by precedence.
  await page.keyboard.press("r");
  await page.keyboard.press("r");
  await page.keyboard.press("r");
  expect(await focusedItem(page)).toBe("reorder-by-precedence");
  await page.keyboard.press("Enter");

  await expect.poll(() => console.count("reorder")).toBe(1);
  await expect(trigger(page)).toBeFocused();
});

test("Change frequency… from the menu chains in the bar, sends one request and returns focus to the trigger", async ({
  page,
}) => {
  const console = await openConsole(page);
  await tabTo(page, trigger(page));
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(bar(page)).toBeFocused();
  await page.keyboard.press("Enter");
  await page.keyboard.type("14.300");
  await page.keyboard.press("Enter");

  await expect.poll(() => console.count("frequency")).toBe(1);
  expect(console.bodies("frequency")[0]).toEqual({ connectionId: HF_ID, operatingFrequency: "14.300" });
  await expect(trigger(page)).toBeFocused();
  await expect(pill(page)).toHaveAttribute("data-frequency-hz", "14300000");
});

test("Close net… from the menu asks first, and Cancel returns focus to the trigger", async ({ page }) => {
  const console = await openConsole(page);
  await tabTo(page, trigger(page));
  await page.keyboard.press("Enter");
  await page.keyboard.press("c");
  await page.keyboard.press("c");
  expect(await focusedItem(page)).toBe("close-net");
  await page.keyboard.press("Enter");
  const question = page.getByRole("alertdialog");
  await expect(question).toBeVisible();
  await expect(question.getByRole("button", { name: /cancel/i })).toBeFocused();
  await page.keyboard.press("Enter");

  await expect(question).toHaveCount(0);
  await expect(trigger(page)).toBeFocused();
  expect(console.count("close")).toBe(0);
});

test("a frequency pill opens Change frequency… with its connection chosen", async ({ page }) => {
  await openConsole(page);
  await tabTo(page, pill(page));
  await page.keyboard.press("Enter");

  await expect(bar(page)).toBeFocused();
  await expect(page.locator("[data-chain-chip]")).toHaveCount(2);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await expect(pill(page)).toBeFocused();
});

test("Tab runs breadcrumb, legend, pill, Session, then the strip toolbar, the bar and the grid, nothing between", async ({
  page,
}) => {
  await openConsole(page);
  await page.getByRole("navigation", { name: /breadcrumb/i }).getByRole("link").first().focus();
  const stops: string[] = [await focusZone(page)];
  for (let press = 0; press < 30; press += 1) {
    await page.keyboard.press("Tab");
    const zone = await focusZone(page);
    stops.push(zone);
    if (zone === "grid") {
      break;
    }
  }
  // Consecutive stops in one zone (the breadcrumb's links) read as one.
  const zones = stops.filter((zone, index) => zone !== stops[index - 1]);
  expect(zones).toEqual(["breadcrumb", "legend", "pill", "session", "toolbar", "bar", "grid"]);
});

test.describe("at desktop width", () => {
  test.use({ viewport: { width: 1280, height: 800 } });

  test("the header's items share one line", async ({ page }) => {
    await openConsole(page);
    const header = page.locator("[data-session-header]");
    const boxes = await header.evaluate((element) =>
      [...element.children].map((child) => {
        const box = child.getBoundingClientRect();
        return { top: box.top, bottom: box.bottom, middle: box.top + box.height / 2 };
      }),
    );
    const middles = boxes.map((box) => box.middle);
    expect(Math.max(...middles) - Math.min(...middles)).toBeLessThanOrEqual(4);
    const tallest = Math.max(...boxes.map((box) => box.bottom - box.top));
    const headerHeight = await header.evaluate((element) => element.getBoundingClientRect().height);
    // One line: the tallest item plus the band's own padding, not two rows.
    expect(headerHeight).toBeLessThan(tallest * 2);
  });
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 375, height: 667 } });

  test("Keyboard shortcuts in the menu turns / off, with no sideways scroll and the open menu inside the viewport", async ({
    page,
  }) => {
    await openConsole(page);
    await trigger(page).focus();
    await page.keyboard.press("Enter");
    const popup = page.locator("[data-session-menu-popup]");
    await expect(popup).toBeVisible();
    const box = await popup.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.x).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width).toBeLessThanOrEqual(375);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);

    await page.keyboard.press("End");
    for (let press = 0; press < 3; press += 1) {
      await page.keyboard.press("ArrowUp");
    }
    expect(await focusedItem(page)).toBe("keyboard-shortcuts");
    await page.keyboard.press("Enter");
    await expect(menu(page)).toHaveCount(0);
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    await page.keyboard.press("/");
    await expect(bar(page)).not.toBeFocused();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  });
});

test("the console passes axe with the Session menu open", async ({ page }) => {
  await openConsole(page);
  await trigger(page).focus();
  await page.keyboard.press("Enter");
  await expect(menu(page)).toBeVisible();

  expect(await axeViolations(page, "main")).toEqual([]);
});

test("the console passes axe paused, with Take control in the strip", async ({ page }) => {
  await openConsole(page, { controlState: "stalled" });
  const takeControl = page.locator("[data-strip-item='take-control']");
  await expect(takeControl).toBeVisible();

  expect(await axeViolations(page, "main")).toEqual([]);
});
