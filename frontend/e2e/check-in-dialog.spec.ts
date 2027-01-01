// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Locator, Page, Route } from "@playwright/test";

import { axeViolations } from "./support/axe";

/**
 * The Edit check-in dialog's layout in a real browser: net control's moderation
 * section sits inside the dialog with the footer's inset, and on a viewport
 * shorter than the dialog every control can still be scrolled to and pressed.
 * jsdom has no layout, so only a browser can measure it. Transport mocked at the
 * browser boundary, as in `close-and-details.spec.ts`.
 */

const SESSION_ID = "00000000-0000-0000-0000-0000000000e9";
const id = (n: number): string => `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;
const SELF_ROW = id(0x2b);
const AT = "2026-07-16T21:04:00Z";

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

function row(checkInId: string, callsign: string, source: "staff" | "self") {
  return {
    checkInId,
    callsign,
    addedAt: "2026-07-16T20:00:00Z",
    addedBy: "00000000-0000-0000-0000-0000000000c8",
    source,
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

function summary() {
  return {
    id: SESSION_ID,
    definitionId: "00000000-0000-0000-0000-000000000007",
    definitionVersion: 3,
    lifecycle: "live",
    connections: [hf],
    startedAt: "2026-07-16T20:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 1,
    participantCount: 2,
    workingCheckInId: null,
    netNote: null,
    controlState: "active",
    rosterOrderMode: "manual",
    viewerRole: "net-control",
    closedBy: null,
    round: 1,
    rollSeq: 1,
    orderSeq: 1,
    arranged: false,
    next: null,
    roundComplete: false,
    roster: [row(id(0x2a), "W1AW", "staff"), row(SELF_ROW, "K0SLF", "self")],
    definition: { title: "Sunday Traffic Net", connections: [hf], netCategory: "traffic", netType: "open" },
  };
}

/** Opens the console as net control and the Edit check-in dialog on the self check-in. */
async function openDialog(page: Page): Promise<Locator> {
  const answer = (route: Route): Promise<void> =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(summary()) });
  await page.route(/\/api\/net-sessions\/[^/]+$/, answer);
  await page.route(/\/api\/net-sessions\/[^/]+\/roles$/, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: "[]" }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/check-ins\/[^/]+\/lock$/, (route) =>
    route.request().method() === "POST"
      ? route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ holderCallsign: "W1AW", expiresAt: AT }) })
      : route.fulfill({ status: 204 }),
  );
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/ws/, (ws) => {
    ws.send(JSON.stringify({ type: "snapshot", session: summary() }));
  });
  await page.goto(`/net-sessions/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", "live");
  const cell = page.getByRole("grid").locator(`[data-grid-row="${SELF_ROW}"][data-grid-column="4"]`);
  await cell.focus();
  await page.keyboard.press("Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  await expect(moderation(dialog)).toBeVisible();
  return dialog;
}

const moderation = (dialog: Locator): Locator => dialog.locator("[aria-label='Moderation']");

async function box(locator: Locator): Promise<{ x: number; y: number; width: number; height: number }> {
  const measured = await locator.boundingBox();
  if (measured === null) {
    throw new Error("the element has no box");
  }
  return measured;
}

test.describe("at 1440 × 900", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("the moderation section sits inside the dialog, inset like the footer on the left and from the bottom", async ({
    page,
  }) => {
    const dialog = await openDialog(page);
    const section = moderation(dialog);
    const frame = await box(dialog);
    // The footer's first control marks its left inset.
    const footer = dialog.getByRole("button", { name: /^save/i }).locator("xpath=..");
    const footerInset = (await box(footer.locator("button").first())).x - frame.x;
    expect(footerInset).toBeGreaterThan(0);

    const parts = [
      section.locator("p").first(),
      section.getByRole("button", { name: /^remove$/i }),
      section.getByRole("button", { name: /block/i }),
    ];
    for (const part of parts) {
      const b = await box(part);
      expect(b.x - frame.x).toBeGreaterThanOrEqual(footerInset - 1);
      expect(b.x + b.width).toBeLessThanOrEqual(frame.x + frame.width - footerInset + 1);
      expect(b.y).toBeGreaterThanOrEqual(frame.y);
      // A bottom inset, so the rounded corner never cuts a button.
      expect(frame.y + frame.height - (b.y + b.height)).toBeGreaterThanOrEqual(8);
    }
    expect(await axeViolations(page, "[role='dialog']")).toEqual([]);
  });
});

for (const viewport of [
  { width: 1440, height: 600 },
  { width: 375, height: 667 },
] as const) {
  test.describe(`at ${viewport.width} × ${viewport.height}, shorter than the dialog`, () => {
    test.use({ viewport });

    test("every control in the dialog can be scrolled into view and pressed", async ({ page }) => {
      const dialog = await openDialog(page);
      const controls = dialog.locator("button, input, select, textarea");
      const count = await controls.count();
      expect(count).toBeGreaterThan(0);
      for (let index = 0; index < count; index += 1) {
        // A trial click scrolls the control into view and checks it is the hit target, without pressing it.
        await controls.nth(index).click({ trial: true, timeout: 3000 });
      }
      for (const named of [
        dialog.getByRole("button", { name: /^save/i }),
        moderation(dialog).getByRole("button", { name: /^remove$/i }),
      ]) {
        await named.scrollIntoViewIfNeeded();
        const b = await box(named);
        expect(b.y).toBeGreaterThanOrEqual(0);
        expect(b.y + b.height).toBeLessThanOrEqual(viewport.height);
      }
      expect(await axeViolations(page, "[role='dialog']")).toEqual([]);
    });
  });
}
