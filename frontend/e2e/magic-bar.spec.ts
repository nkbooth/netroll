// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Page, Route } from "@playwright/test";

import { axeViolations } from "./support/axe";

/**
 * The magic bar in a real browser: focus and type-ahead survive a held check-in
 * POST, the results open over the roster without moving it, and the open
 * results pass axe. jsdom has no layout and no real focus model, so these are
 * the claims only a browser can check. The transport is mocked at the browser
 * boundary, as in `reconnect.spec.ts`.
 */

const SESSION_ID = "00000000-0000-0000-0000-0000000000e3";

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

function row(n: number, callsign: string) {
  return {
    checkInId: `00000000-0000-0000-0000-0000000000${n.toString(16).padStart(2, "0")}`,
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

const summary = {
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
  workingCheckInId: null,
  netNote: null,
  controlState: "active",
  rosterOrderMode: "manual",
  viewerRole: "net-control",
  roster: [row(0x2a, "W1AW"), row(0x2b, "W1AX"), row(0x2c, "N1CCK")],
  definition: {
    title: "Sunday Traffic Net",
    connections: [hf],
    netCategory: "traffic",
    netType: "open",
  },
};

/** Serves the session and its socket; check-in POSTs are held until released. */
async function openConsole(page: Page): Promise<{ releaseCheckIns: () => void }> {
  const held: Route[] = [];
  await page.route(/\/api\/net-sessions\/[^/]+$/, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(summary) }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/check-in-autofill/, (route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ name: null, location: null, outcome: "not-found", source: null }),
    }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/roles$/, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: "[]" }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/check-ins$/, (route) => {
    held.push(route);
  });
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/ws/, (ws) => {
    ws.send(JSON.stringify({ type: "snapshot", session: summary }));
  });
  await page.goto(`/net-sessions/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", "live");
  return {
    releaseCheckIns: () => {
      for (const route of held) {
        void route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify(summary) });
      }
    },
  };
}

function bar(page: Page) {
  return page.getByRole("form", { name: /check in or run an action/i }).getByRole("combobox");
}

test("Enter keeps focus in the bar and keystrokes typed during the save land in it", async ({
  page,
}) => {
  const { releaseCheckIns } = await openConsole(page);

  await page.keyboard.press("/");
  await expect(bar(page)).toBeFocused();
  await page.keyboard.type("K2ABC");
  await page.keyboard.press("Enter");
  // The POST is still held open here: nothing has settled.
  await page.keyboard.type("W1XYZ");

  await expect(bar(page)).toBeFocused();
  await expect(bar(page)).toHaveValue("W1XYZ");
  await expect(page.locator('[data-state="pending"] [data-callsign]')).toHaveText("K2ABC");
  releaseCheckIns();
});

test("opening the results does not move the roster", async ({ page }) => {
  await openConsole(page);
  const firstRow = page.getByRole("grid").locator("[role='row'][data-state]").first();
  const before = await firstRow.boundingBox();

  await bar(page).click();
  await page.keyboard.type("w1");
  await expect(page.getByRole("listbox")).toBeVisible();

  expect(await firstRow.boundingBox()).toEqual(before);
});

test("the open results pass axe", async ({ page }) => {
  await openConsole(page);
  await bar(page).click();
  await page.keyboard.type("W1AW");
  await expect(page.getByRole("listbox")).toBeVisible();

  const violations = await axeViolations(page, 'form[aria-label="Check in or run an action"]');
  expect(violations).toEqual([]);
});
