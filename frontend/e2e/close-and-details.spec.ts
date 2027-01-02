// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Locator, Page, Route, WebSocketRoute } from "@playwright/test";

import { axeViolations } from "./support/axe";

/**
 * The console's close and the phone's Details button in a real browser: where
 * focus lands when the net closes, what the closed summary says a remote close
 * cost, and the Details button's place, size and focus round trip at phone and
 * 400%-zoom widths. Keyboard only, the transport mocked at the browser
 * boundary as in `session-menu.spec.ts`.
 */

const SESSION_ID = "00000000-0000-0000-0000-0000000000e7";
const id = (n: number): string => `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;
const HF_ID = "00000000-0000-0000-0000-000000001604";
const ECHOED = id(0x99);
const AT = "2026-07-16T21:04:00Z";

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
  lifecycle: "live" | "closed";
  seq: number;
  viewerRole: string;
  extra: { checkInId: string; callsign: string }[];
}

function row(checkInId: string, callsign: string) {
  return {
    checkInId,
    callsign,
    addedAt: "2026-07-16T20:00:00Z",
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

function summary(model: Model) {
  const closed = model.lifecycle === "closed";
  return {
    id: SESSION_ID,
    definitionId: "00000000-0000-0000-0000-000000000007",
    definitionVersion: 3,
    lifecycle: model.lifecycle,
    connections: [hf],
    startedAt: "2026-07-16T20:00:00Z",
    closedAt: closed ? AT : null,
    durationSeconds: closed ? 3840 : null,
    latestSeq: model.seq,
    participantCount: 2 + model.extra.length,
    workingCheckInId: null,
    netNote: null,
    controlState: "active",
    rosterOrderMode: "manual",
    viewerRole: model.viewerRole,
    closedBy: closed ? "W2XYZ" : null,
    round: 1,
    rollSeq: 1,
    orderSeq: 1,
    arranged: false,
    next: id(0x2a),
    roundComplete: false,
    roster: [row(id(0x2a), "W1AW"), row(id(0x2b), "W1AX"), ...model.extra.map((r) => row(r.checkInId, r.callsign))],
    definition: { title: "Sunday Traffic Net", connections: [hf], netCategory: "traffic", netType: "open" },
  };
}

interface Console {
  readonly model: Model;
  readonly push: (kind: string, payload: Record<string, unknown>) => void;
  readonly checkIns: () => Record<string, unknown>[];
}

async function openConsole(page: Page, viewerRole = "owner"): Promise<Console> {
  const model: Model = { lifecycle: "live", seq: 1, viewerRole, extra: [] };
  const checkIns: Record<string, unknown>[] = [];
  let socket: WebSocketRoute | null = null;
  const answer = (route: Route, status = 200): Promise<void> =>
    route.fulfill({ status, contentType: "application/json", body: JSON.stringify(summary(model)) });

  await page.route(/\/api\/net-sessions\/[^/]+$/, (route) => answer(route));
  await page.route(/\/api\/net-sessions\/[^/]+\/roles$/, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: "[]" }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/close$/, (route) => {
    model.lifecycle = "closed";
    model.seq += 1;
    return answer(route);
  });
  await page.route(/\/api\/net-sessions\/[^/]+\/check-ins$/, (route) => {
    checkIns.push(JSON.parse(route.request().postData() ?? "{}") as Record<string, unknown>);
    return answer(route, 201);
  });
  await page.route(/\/api\/net-sessions\/[^/]+\/check-ins\/[^/]+\/lock$/, (route) =>
    route.request().method() === "POST"
      ? route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ holderCallsign: "W1AW", expiresAt: AT }) })
      : route.fulfill({ status: 204 }),
  );
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/ws/, (ws) => {
    socket = ws;
    ws.send(JSON.stringify({ type: "snapshot", session: summary(model) }));
  });
  await page.goto(`/net-sessions/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", "live");
  return {
    model,
    checkIns: () => checkIns,
    push: (kind, payload) => {
      model.seq += 1;
      if (kind === "session.closed") {
        model.lifecycle = "closed";
      }
      socket?.send(JSON.stringify({ type: "event", seq: model.seq, at: AT, actorId: id(0x12c), kind, payload }));
    },
  };
}

const trigger = (page: Page): Locator => page.getByRole("button", { name: "Session", exact: true });
const form = (page: Page): Locator => page.getByRole("form", { name: /check in or run an action/i });
const bar = (page: Page): Locator => form(page).getByRole("combobox");
const details = (page: Page): Locator => page.locator("[data-details-button]");
const focusedId = (page: Page): Promise<string | null> => page.evaluate(() => document.activeElement?.id ?? null);
const focused = (locator: Locator): Promise<boolean> =>
  locator.evaluate((element) => element === document.activeElement);

/** Tabs from the breadcrumb's first link until `target` has focus, or fails. */
async function tabTo(page: Page, target: Locator): Promise<void> {
  await page.getByRole("navigation", { name: /breadcrumb/i }).getByRole("link").first().focus();
  for (let press = 0; press < 30; press += 1) {
    if (await focused(target)) {
      return;
    }
    await page.keyboard.press("Tab");
  }
  await expect(target).toBeFocused();
}

/** Checks `callsign` in from the phone bar by keyboard and echoes it back as `ECHOED`. */
async function phoneCheckIn(page: Page, console: Console, callsign: string): Promise<void> {
  await bar(page).focus();
  await page.keyboard.type(callsign);
  await page.keyboard.press("Tab");
  await expect(form(page).locator("button[type='submit']")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect.poll(() => console.checkIns().length).toBe(1);
  const { clientEventId } = console.checkIns()[0] as { clientEventId: string };
  console.model.extra.push({ checkInId: ECHOED, callsign });
  console.push("checkin.added", { checkInId: ECHOED, callsign, clientEventId });
  await expect(details(page)).toBeVisible();
}

test.describe("the close", () => {
  test("Close net… from the Session menu by keyboard lands on the closed heading, and Tab reaches Download CSV", async ({
    page,
  }) => {
    await openConsole(page);
    await tabTo(page, trigger(page));
    await page.keyboard.press("Enter");
    for (let press = 0; press < 20; press += 1) {
      if ((await page.evaluate(() => document.activeElement?.getAttribute("data-menu-item"))) === "close-net") {
        break;
      }
      await page.keyboard.press("ArrowDown");
    }
    await page.keyboard.press("Enter");
    await expect(page.getByRole("alertdialog")).toBeVisible();
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Enter");

    await expect.poll(() => focusedId(page)).toBe("closed-summary-heading");
    await page.keyboard.press("Tab");
    expect(await page.evaluate(() => document.activeElement?.hasAttribute("download") ?? false)).toBe(true);
    expect(await axeViolations(page, "main")).toEqual([]);
  });

  test("a pushed close with text in the bar lands on the heading and shows the bar's Not saved line", async ({ page }) => {
    const console = await openConsole(page);
    await bar(page).fill("K1ABC");

    console.push("session.closed", {});

    await expect.poll(() => focusedId(page)).toBe("closed-summary-heading");
    await expect(page.locator("[data-not-saved='bar']")).toContainText("K1ABC");
    expect(await axeViolations(page, "main")).toEqual([]);
  });

  test("a pushed close with the net note open on a draft lands on the heading and shows the note's Not saved line", async ({
    page,
  }) => {
    const console = await openConsole(page);
    await tabTo(page, trigger(page));
    await page.keyboard.press("Enter");
    for (let press = 0; press < 20; press += 1) {
      if ((await page.evaluate(() => document.activeElement?.getAttribute("data-menu-item"))) === "net-note") {
        break;
      }
      await page.keyboard.press("ArrowDown");
    }
    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog")).toBeVisible();
    await page.keyboard.type("Band is long tonight");

    console.push("session.closed", {});

    await expect.poll(() => focusedId(page)).toBe("closed-summary-heading");
    await expect(page.locator("[data-not-saved='note']")).toBeVisible();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    expect(await axeViolations(page, "main")).toEqual([]);
  });
});

test.describe("the phone's Details at 375 × 667", () => {
  test.use({ viewport: { width: 375, height: 667 }, hasTouch: true });

  test("sits after Check in, at the end of the undo line clear of the dock, opens the modal by keyboard and takes focus back on Esc", async ({
    page,
  }) => {
    const console = await openConsole(page);
    await phoneCheckIn(page, console, "K2ABC");

    // The next Tab stop after Check in.
    await form(page).locator("button[type='submit']").focus();
    await page.keyboard.press("Tab");
    await expect(details(page)).toBeFocused();

    const button = await details(page).boundingBox();
    const undo = await page.locator("[data-now-working-strip] [data-decision-status]").boundingBox();
    const dock = await page.locator("[data-strip-dock='docked']").boundingBox();
    expect(button).not.toBeNull();
    expect(undo).not.toBeNull();
    expect(dock).not.toBeNull();
    if (button === null || undo === null || dock === null) {
      throw new Error("asserted non-null above; this only narrows the types");
    }
    expect(button.width).toBeGreaterThanOrEqual(44);
    expect(button.height).toBeGreaterThanOrEqual(44);
    // At the end of the undo line: in its right half, not past its edge, its box across the line's.
    expect(button.x).toBeGreaterThanOrEqual(undo.x + undo.width / 2);
    expect(button.x + button.width).toBeLessThanOrEqual(undo.x + undo.width + 2);
    expect(button.y).toBeLessThan(undo.y + undo.height);
    expect(button.y + button.height).toBeGreaterThan(undo.y);
    expect(dock.y - (button.y + button.height)).toBeGreaterThanOrEqual(8);
    expect(await axeViolations(page, "main")).toEqual([]);

    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog.locator("[data-field='callsign']")).toHaveValue("K2ABC");
    expect(await axeViolations(page, "main")).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(details(page)).toBeFocused();
  });

  test("gives a Relay the Details sheet with Staying, Way in and Relayed by alone", async ({ page }) => {
    const console = await openConsole(page, "relay");
    await phoneCheckIn(page, console, "K2ABC");
    await details(page).focus();
    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();

    const fields = await dialog.locator("[data-field]").evaluateAll((elements) =>
      elements.map((element) => element.getAttribute("data-field")).sort(),
    );
    expect(fields).toEqual(["relayed-by", "staying", "via"]);
    expect(await axeViolations(page, "main")).toEqual([]);
  });
});

test.describe("the phone's Details at 320 × 640 (400% zoom)", () => {
  test.use({ viewport: { width: 320, height: 640 } });

  test("draws the button and opens the modal from it", async ({ page }) => {
    const console = await openConsole(page);
    await phoneCheckIn(page, console, "K2ABC");
    expect(await axeViolations(page, "main")).toEqual([]);
    await details(page).focus();
    await page.keyboard.press("Enter");

    await expect(page.getByRole("dialog")).toBeVisible();
    expect(await axeViolations(page, "main")).toEqual([]);
  });
});

test.describe("the phone's Details at 320 × 240 (a desktop at 400% zoom, the dock static)", () => {
  test.use({ viewport: { width: 320, height: 240 }, hasTouch: true });

  test("sits beside the undo line clear of the strip's toolbar, opens the modal by keyboard and takes focus back on Esc", async ({
    page,
  }) => {
    const console = await openConsole(page);
    await phoneCheckIn(page, console, "K2ABC");
    // Under 480 px of height the toolbar is not docked to the viewport's foot.
    await expect(page.locator("[data-strip-dock='inline']")).toHaveCount(1);
    await expect(page.locator("[data-strip-dock='docked']")).toHaveCount(0);

    await form(page).locator("button[type='submit']").focus();
    await page.keyboard.press("Tab");
    await expect(details(page)).toBeFocused();
    await details(page).scrollIntoViewIfNeeded();
    // Chromium may scroll to the focused button a frame after the focus lands.
    await expect(details(page)).toBeInViewport({ ratio: 1 });

    const button = await details(page).boundingBox();
    const undo = await page.locator("[data-now-working-strip] [data-decision-status]").boundingBox();
    const toolbar = await page.locator("[data-strip-dock='inline']").boundingBox();
    expect(button).not.toBeNull();
    expect(undo).not.toBeNull();
    expect(toolbar).not.toBeNull();
    if (button === null || undo === null || toolbar === null) {
      throw new Error("asserted non-null above; this only narrows the types");
    }
    expect(button.width).toBeGreaterThanOrEqual(44);
    expect(button.height).toBeGreaterThanOrEqual(44);
    // Wholly inside the 320 px window: no sideways scroll to reach it.
    expect(button.x).toBeGreaterThanOrEqual(0);
    expect(button.x + button.width).toBeLessThanOrEqual(320);
    // Beside the undo line: in its right half, not past its edge, its box across the line's.
    expect(button.x).toBeGreaterThanOrEqual(undo.x + undo.width / 2);
    expect(button.x + button.width).toBeLessThanOrEqual(undo.x + undo.width + 2);
    expect(button.y).toBeLessThan(undo.y + undo.height);
    expect(button.y + button.height).toBeGreaterThan(undo.y);
    // Clear of the static toolbar: the two boxes do not overlap.
    const apart =
      button.y + button.height <= toolbar.y ||
      toolbar.y + toolbar.height <= button.y ||
      button.x + button.width <= toolbar.x ||
      toolbar.x + toolbar.width <= button.x;
    expect(apart).toBe(true);
    expect(await axeViolations(page, "main")).toEqual([]);

    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog.locator("[data-field='callsign']")).toHaveValue("K2ABC");
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(details(page)).toBeFocused();
  });
});
