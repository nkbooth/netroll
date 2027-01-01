// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Route } from "@playwright/test";

/**
 * The LAYOUT proof for a Discovery row's connection lines, the one property the
 * gated suite cannot see: `npm test` runs on jsdom, which has no layout engine,
 * so every `scrollWidth`, `clientWidth` and `getBoundingClientRect()` reads zero
 * there. This spec asserts the outcome in a real browser.
 *
 * `boundingBox().width` of the content cell is not the assertion: a grid item's
 * border box is sized to its track whatever its content does. Content overflow
 * (`scrollWidth > clientWidth`) and the painted descendants' edges against the
 * rail and the row are what discriminate.
 *
 * Route-mocked at the browser boundary the way `reconnect.spec.ts` mocks its
 * transport: no Rust backend, no Postgres, no auth.
 */

const connection = (overrides: Record<string, unknown>) => ({
  id: "conn-0",
  position: 0,
  kind: "hf",
  plannedFrequencyHz: null,
  band: null,
  mode: null,
  repeaterOffsetHz: null,
  toneMode: null,
  toneValue: null,
  node: null,
  reflector: null,
  network: null,
  talkgroup: null,
  label: null,
  detail: null,
  ...overrides,
});

// Internet-only: no `hf`, no `repeater`, so the summary takes the unbounded
// branch. An RF net is one line before AND after the fix and proves nothing.
const FOUR_WAYS = [
  connection({ id: "c-echo", position: 0, kind: "echolink", node: "12345" }),
  connection({
    id: "c-dmr",
    position: 1,
    kind: "dmr",
    talkgroup: "3100",
    network: "Brandmeister",
  }),
  connection({ id: "c-dstar", position: 2, kind: "dstar", reflector: "REF030C" }),
  connection({ id: "c-ysf", position: 3, kind: "ysf", reflector: "FCS001-99" }),
];

const upcomingNet = {
  id: "def-e2e",
  definitionVersion: 1,
  occurrenceId: "occ-e2e",
  // Inside the timeline's week, or the row is never drawn.
  scheduledStartAt: new Date(Date.now() + 3 * 60 * 60_000).toISOString(),
  title: "Internet Only Net",
  description: null,
  country: null,
  state: null,
  grid: null,
  netCategory: "traffic",
  netType: "open",
  expectedDurationMinutes: null,
  linkToken: "tok-internet",
  matchedConnectionId: null,
  connections: FOUR_WAYS,
};

test.use({ viewport: { width: 1280, height: 900 } });

test("the connection cell stays inside its column on a multi-connection net", async ({
  page,
}) => {
  await page.route(/\/api\/discovery(\?.*)?$/, (route: Route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        activeNow: [],
        upcoming: [upcomingNet],
        applied: { sort: "time" },
      }),
    }),
  );

  await page.goto("/");
  const row = page.getByRole("row").filter({ hasText: "Internet Only Net" });
  const content = row.locator(".discovery-content");
  await expect(row.getByTestId("connection-line")).toHaveCount(FOUR_WAYS.length);

  // 1. The content fits the box it is painted in.
  const overflow = await content.evaluate((el) => ({
    scrollWidth: el.scrollWidth,
    clientWidth: el.clientWidth,
  }));
  expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.clientWidth);

  // 2. No connection line's ink leaves the content cell on either side: not
  //    over the time rail to its left, not past the row's edge to its right.
  const edges = await row.evaluate((el) => {
    const lines = Array.from(el.querySelectorAll('[data-testid="connection-line"] *'));
    const rects = lines.map((line) => line.getBoundingClientRect());
    return {
      left: Math.min(...rects.map((r) => r.left)),
      right: Math.max(...rects.map((r) => r.right)),
      railRight: (el.querySelector(".discovery-rail") as HTMLElement).getBoundingClientRect().right,
      contentRight: (el.querySelector(".discovery-content") as HTMLElement).getBoundingClientRect().right,
      rowRight: el.getBoundingClientRect().right,
    };
  });
  expect(edges.left).toBeGreaterThanOrEqual(edges.railRight);
  expect(edges.right).toBeLessThanOrEqual(edges.contentRight + 1);
  expect(edges.right).toBeLessThanOrEqual(edges.rowRight);
});
