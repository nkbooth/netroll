// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Page, WebSocketRoute } from "@playwright/test";

import { axeViolations } from "./support/axe";

/**
 * The Now-working strip in a real browser: where focus sits after a decision, a
 * held key that must not walk the roll call, `Esc` from the bar, the phone dock
 * and axe. jsdom has no layout, no real key repeat and no visual viewport, so
 * these are the claims only a browser can check. The transport is mocked at the
 * browser boundary, as in `magic-bar.spec.ts`.
 */

const SESSION_ID = "00000000-0000-0000-0000-0000000000e4";
const W1AW = "00000000-0000-0000-0000-00000000002a";
const W1AX = "00000000-0000-0000-0000-00000000002b";
const N1CCK = "00000000-0000-0000-0000-00000000002c";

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

function row(checkInId: string, callsign: string) {
  return {
    checkInId,
    callsign,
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
  };
}

function summary(overrides: Record<string, unknown> = {}) {
  return {
    id: SESSION_ID,
    definitionId: "00000000-0000-0000-0000-000000000007",
    definitionVersion: 3,
    lifecycle: "live",
    connections: [hf],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 1,
    participantCount: 0,
    workingCheckInId: W1AW,
    netNote: null,
    controlState: "active",
    rosterOrderMode: "manual",
    viewerRole: "net-control",
    round: 1,
    rollSeq: 1,
    orderSeq: 1,
    arranged: false,
    next: W1AX,
    roundComplete: false,
    roster: [row(W1AW, "W1AW"), row(W1AX, "W1AX"), row(N1CCK, "N1CCK")],
    definition: {
      title: "Sunday Traffic Net",
      connections: [hf],
      netCategory: "traffic",
      netType: "open",
    },
    ...overrides,
  };
}

interface Console {
  readonly advances: () => number;
  /** The server's side of a landed Heard on W1AW: its events, then its `next` frame. */
  readonly foldHeard: () => void;
}

async function openConsole(page: Page): Promise<Console> {
  let advances = 0;
  let socket: WebSocketRoute | null = null;
  await page.route(/\/api\/net-sessions\/[^/]+$/, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(summary()) }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/roles$/, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: "[]" }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/advance$/, (route) => {
    advances += 1;
    void route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify(summary({ latestSeq: 3, rollSeq: 3, workingCheckInId: W1AX, next: N1CCK })),
    });
  });
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/ws/, (ws) => {
    socket = ws;
    ws.send(JSON.stringify({ type: "snapshot", session: summary() }));
  });
  await page.goto(`/net-sessions/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", "live");
  return {
    advances: () => advances,
    foldHeard: () => {
      const at = "2026-07-16T00:05:00Z";
      socket?.send(
        JSON.stringify({
          type: "event",
          seq: 2,
          at,
          kind: "station.outcome-set",
          payload: { checkInId: W1AW, outcome: "worked", attempts: 0 },
        }),
      );
      socket?.send(JSON.stringify({ type: "event", seq: 3, at, kind: "cursor.moved", payload: { checkInId: W1AX } }));
      socket?.send(JSON.stringify({ type: "next", seq: 3, next: N1CCK, roundComplete: false }));
    },
  };
}

const strip = (page: Page) => page.locator("[data-now-working-strip]");
const heard = (page: Page) => page.locator("[data-strip-item='heard']");

test("after Heard, next, focus is on the toolbar's Heard, next button", async ({ page }) => {
  const console = await openConsole(page);
  await heard(page).focus();
  await page.keyboard.press("Enter");
  await expect.poll(console.advances).toBe(1);
  console.foldHeard();
  await expect(strip(page)).toHaveAttribute("data-working-key", W1AX);

  await expect(heard(page)).toBeFocused();
});

test("a held Enter sends one advance, however long it is held", async ({ page }) => {
  const console = await openConsole(page);
  await heard(page).focus();
  await page.keyboard.down("Enter");
  await expect.poll(console.advances).toBe(1);
  // Land the first decision, so only the key guard can stop the repeat.
  console.foldHeard();
  await expect(strip(page)).toHaveAttribute("data-working-key", W1AX);
  await page.keyboard.down("Enter");
  await page.keyboard.down("Enter");
  await page.keyboard.up("Enter");

  await page.waitForTimeout(200);
  expect(console.advances()).toBe(1);
});

test("Esc from the bar lands on the strip toolbar", async ({ page }) => {
  await openConsole(page);
  await page.keyboard.press("/");
  await page.keyboard.type("zz");
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");

  await expect(heard(page)).toBeFocused();
});

test.describe("on a phone in portrait", () => {
  test.use({ viewport: { width: 375, height: 667 } });

  test("the decision buttons dock to the bottom of the viewport", async ({ page }) => {
    await openConsole(page);
    const dock = page.locator("[data-strip-dock]");
    await expect(dock).toHaveAttribute("data-strip-dock", "docked");
    const box = await dock.boundingBox();

    expect(box).not.toBeNull();
    expect(Math.round((box?.y ?? 0) + (box?.height ?? 0))).toBe(667);
  });
});

test.describe("on a phone in landscape", () => {
  test.use({ viewport: { width: 667, height: 375 } });

  test("the decision buttons stay in the strip, static", async ({ page }) => {
    await openConsole(page);
    const dock = page.locator("[data-strip-dock]");
    await expect(dock).toHaveAttribute("data-strip-dock", "inline");
    const keys = await dock.boundingBox();
    const band = await strip(page).boundingBox();

    expect(keys).not.toBeNull();
    expect(band).not.toBeNull();
    expect(keys!.y).toBeGreaterThanOrEqual(band!.y);
    expect(keys!.y + keys!.height).toBeLessThanOrEqual(band!.y + band!.height);
  });
});

test("the strip passes axe while working and with a chooser open", async ({ page }) => {
  await openConsole(page);
  expect(await axeViolations(page, "[data-now-working-strip]")).toEqual([]);

  await heard(page).focus();
  await page.keyboard.press("p");
  await expect(page.getByRole("menu")).toBeVisible();
  expect(await axeViolations(page, "[data-now-working-strip]")).toEqual([]);
});
