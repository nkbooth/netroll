// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Page, Route } from "@playwright/test";

/**
 * The LAYOUT proof for Discovery's filter column at ≥1024px: it stays in view
 * while the page scrolls, and it never becomes a scroller of its own. jsdom
 * applies no stylesheet and no media query, so only a real browser can see
 * either property. Route-mocked at the browser boundary like its siblings.
 */

const upcomingNet = (index: number) => ({
  id: `def-${index}`,
  definitionVersion: 1,
  occurrenceId: `occ-${index}`,
  // Spread through the timeline's week so the list is taller than any viewport.
  scheduledStartAt: new Date(Date.now() + (index + 2) * 60 * 60_000).toISOString(),
  title: `Column Net ${index}`,
  description: null,
  country: null,
  state: null,
  grid: null,
  netCategory: "traffic",
  netType: "open",
  expectedDurationMinutes: null,
  linkToken: `tok-${index}`,
  matchedConnectionId: null,
  connections: [],
});

async function openDiscovery(page: Page, path = "/"): Promise<void> {
  await page.route(/\/api\/discovery(\?.*)?$/, (route: Route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        activeNow: [],
        upcoming: Array.from({ length: 60 }, (_, index) => upcomingNet(index)),
        applied: { sort: "time" },
      }),
    }),
  );
  await page.goto(path);
  await expect(page.getByRole("link", { name: /^Column Net 0\b/ })).toBeVisible();
}

const column = (page: Page) => page.getByRole("search", { name: "Filter nets" });

test("the filter column stays at the top of the viewport while the list scrolls", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await openDiscovery(page);

  await page.evaluate(() => window.scrollTo(0, 1200));
  await expect.poll(() => page.evaluate(() => window.scrollY)).toBeGreaterThan(600);
  const top = await column(page).evaluate((el) => el.getBoundingClientRect().top);
  expect(Math.abs(top)).toBeLessThanOrEqual(1);
});

test("the filter column never scrolls on its own, at any desktop height", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 1000 });
  // A filter set shows Clear filters, the tallest the column gets without a notice.
  await openDiscovery(page, "/?band=2m");
  await expect(page.getByRole("button", { name: "Clear filters" })).toBeVisible();

  for (const height of [1000, 900, 800, 768, 740, 700, 650, 600, 560]) {
    await page.setViewportSize({ width: 1280, height });
    const box = await column(page).evaluate((el) => ({
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
    }));
    expect(box.scrollHeight, `viewport height ${height}`).toBeLessThanOrEqual(box.clientHeight + 1);
  }
});
