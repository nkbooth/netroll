// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Page, Route, WebSocketRoute } from "@playwright/test";

import { axeViolations } from "./support/axe";

/**
 * The participant page (`/live/:id`) of a closed net, in a real browser: loaded
 * closed by a direct link, and closed under the viewer by the public stream.
 * The transport is mocked at the browser boundary, as `reconnect.spec.ts` does.
 */

const SESSION_ID = "00000000-0000-0000-0000-0000000000e7";
const W1AW = "00000000-0000-0000-0000-00000000002a";
const N1CCK = "00000000-0000-0000-0000-00000000002b";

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

function publicView(lifecycle: "live" | "closed") {
  return {
    id: SESSION_ID,
    lifecycle,
    controlState: "active",
    connections: [hf],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: lifecycle === "closed" ? "2026-07-16T01:23:45Z" : null,
    durationSeconds: lifecycle === "closed" ? 5025 : null,
    latestSeq: 3,
    participantCount: 2,
    workingCheckInId: null,
    rosterOrderMode: "manual",
    next: null,
    roster: [
      { checkInId: W1AW, callsign: "W1AW", addedAt: "t", source: "staff", staying: "in-and-out", precedence: "routine", version: 1 },
      { checkInId: N1CCK, callsign: "N1CCK", addedAt: "t", source: "self", staying: "in-and-out", precedence: "routine", version: 1 },
    ],
    definition: { title: "Sunday Traffic Net", connections: [hf], netCategory: "traffic", netType: "open" },
  };
}

/** Serves the public view and an account-less /me; hands back the public socket once it opens. */
async function serve(page: Page, lifecycle: "live" | "closed"): Promise<() => WebSocketRoute | null> {
  await page.route(/\/api\/accounts\/me$/, (route: Route) =>
    route.fulfill({
      status: 401,
      contentType: "application/problem+json",
      body: JSON.stringify({ type: "/errors/unauthenticated", status: 401 }),
    }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/live$/, (route: Route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(publicView(lifecycle)) }),
  );
  let socket: WebSocketRoute | null = null;
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/live\/ws/, (ws) => {
    socket = ws;
    ws.send(JSON.stringify({ type: "next", seq: 3, next: null }));
  });
  return () => socket;
}

const header = (page: Page) => page.locator("[data-session-header]");

for (const theme of ["dark", "light"] as const) {
  for (const width of [1280, 320] as const) {
    test(`a closed net loads closed by direct link, ${theme} theme at ${width} px`, async ({ page }) => {
      await page.setViewportSize({ width, height: 800 });
      await page.addInitScript((stored) => localStorage.setItem("netroll-theme", stored), theme);
      await serve(page, "closed");

      await page.goto(`/live/${SESSION_ID}`);
      await expect(page.getByRole("list", { name: "Roster" })).toBeVisible();
      await expect(header(page)).toHaveAttribute("data-lifecycle", "closed");
      await expect(page.getByTestId("live-dot")).toHaveCount(0);
      await expect(page.getByTestId("connection-status")).toHaveCount(0);
      await expect(page.locator("[data-self-check-in-bar]")).toHaveCount(0);
      await expect(page.locator("[data-stat='duration']")).toBeVisible();
      // html clips overflow-x, so scrollWidth cannot tell; and the header's own box takes its
      // parent's width whatever its children do, so each closed part is measured itself.
      for (const part of [
        header(page).getByRole("heading", { level: 2 }),
        page.locator("[data-closed-tag]"),
        page.locator("[data-stat='duration']"),
        page.locator("[data-stat='checked-in']"),
      ]) {
        const box = await part.boundingBox();
        expect(box).not.toBeNull();
        expect(box?.x ?? -1).toBeGreaterThanOrEqual(0);
        expect((box?.x ?? 0) + (box?.width ?? 0)).toBeLessThanOrEqual(width);
      }
      expect(await axeViolations(page, "body")).toEqual([]);
    });
  }
}

test("a live close turns the page closed and moves focus from Check in to the title", async ({ page }) => {
  const socket = await serve(page, "live");

  await page.goto(`/live/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", "live");
  const checkIn = page.locator("[data-action='check-in']");
  await checkIn.focus();
  await expect(checkIn).toBeFocused();

  socket()?.send(
    JSON.stringify({
      type: "event",
      seq: 4,
      actorId: "00000000-0000-0000-0000-0000000000ff",
      at: "2026-07-16T01:23:45Z",
      kind: "session.closed",
      payload: {},
    }),
  );

  await expect(header(page)).toHaveAttribute("data-lifecycle", "closed");
  await expect(page.locator("[data-self-check-in-bar]")).toHaveCount(0);
  await expect(header(page).getByRole("heading", { level: 2 })).toBeFocused();
  await expect(page.getByTestId("live-dot")).toHaveCount(0);
  expect(await axeViolations(page, "body")).toEqual([]);
});
