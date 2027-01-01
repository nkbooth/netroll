// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Page, Route } from "@playwright/test";

/**
 * The PAINT proof for the Discovery timeline's texture and time rail: the
 * gutter, the spine, the nodes and the rail's width are pseudo-elements and
 * media queries, which jsdom never applies. Route-mocked at the browser
 * boundary like its siblings, on a fixed clock so the rail's widest 12-hour
 * clocks ("10:00 AM") are on the page.
 */

test.use({ timezoneId: "America/New_York", locale: "en-US" });

// Monday 2026-10-12, 9:00 AM in New York.
const NOW = new Date("2026-10-12T13:00:00Z");

const net = (id: string, startAt: string) => ({
  id: `def-${id}`,
  definitionVersion: 1,
  occurrenceId: `occ-${id}`,
  scheduledStartAt: startAt,
  title: `Texture Net ${id}`,
  description: null,
  country: null,
  state: "CT",
  grid: null,
  netCategory: "traffic",
  netType: "open",
  expectedDurationMinutes: null,
  linkToken: `tok-${id}`,
  matchedConnectionId: null,
  connections: [],
});

async function openDiscovery(page: Page, path = "/"): Promise<void> {
  await page.clock.setFixedTime(NOW);
  await page.route(/\/api\/discovery(\?.*)?$/, (route: Route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        activeNow: [net("live", "2026-10-12T12:19:00Z")],
        upcoming: [
          // 10:00 AM today, 10:00 AM tomorrow, and 10:30 PM Tuesday (Wed in UTC).
          net("soon", "2026-10-12T14:00:00Z"),
          net("tue", "2026-10-13T14:00:00Z"),
          net("late", "2026-10-14T02:30:00Z"),
        ],
        applied: { sort: "time" },
      }),
    }),
  );
  await page.goto(path);
  await expect(page.getByRole("link", { name: /^Texture Net soon\b/ })).toBeVisible();
}

const list = (page: Page) => page.locator(".discovery-list");

/** Doubles every element's font size, as text-only zoom at 200% does. */
async function zoomTextOnly(page: Page): Promise<void> {
  await page.evaluate(() => {
    const sizes = [...document.querySelectorAll<HTMLElement>("body *")].map(
      (element) => [element, parseFloat(getComputedStyle(element).fontSize)] as const,
    );
    for (const [element, size] of sizes) {
      element.style.setProperty("font-size", `${size * 2}px`, "important");
    }
  });
}

/** WCAG 1.4.12's text-spacing override. */
async function spaceText(page: Page): Promise<void> {
  await page.addStyleTag({
    content:
      "* { line-height: 1.5 !important; letter-spacing: 0.12em !important; word-spacing: 0.16em !important; }" +
      " p { margin-bottom: 2em !important; }",
  });
}

/**
 * Every rail's painted text against its own right edge, plus the widths the
 * gutter, the rows' rail track and the headings' text inset resolve to.
 */
function measureRails(page: Page) {
  return page.evaluate(() => {
    const listElement = document.querySelector<HTMLElement>(".discovery-list");
    if (listElement === null) {
      throw new Error("no .discovery-list");
    }
    const gutter = parseFloat(getComputedStyle(listElement, "::before").width);
    const rails = [...listElement.querySelectorAll<HTMLElement>(".discovery-rail")].map((rail) => {
      const edge = rail.getBoundingClientRect().right;
      const walker = document.createTreeWalker(rail, NodeFilter.SHOW_TEXT);
      let overflow = 0;
      for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
        const parent = node.parentElement;
        // Visually hidden pauses are clipped to 1px and never paint.
        if (parent === null || getComputedStyle(parent).position === "absolute" || node.textContent?.trim() === "") {
          continue;
        }
        const range = document.createRange();
        range.selectNodeContents(node);
        overflow = Math.max(overflow, range.getBoundingClientRect().right - edge);
      }
      return { id: rail.id, width: rail.getBoundingClientRect().width, overflow };
    });
    const insets = [...listElement.querySelectorAll<HTMLElement>(".discovery-heading")].map((heading) =>
      parseFloat(getComputedStyle(heading).paddingLeft),
    );
    const space4 = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--space-4"));
    return { gutter, rails, insets, space4 };
  });
}

test("one tinted gutter runs the whole list, as wide as every row's rail", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await openDiscovery(page);

  const gutter = await list(page).evaluate((element) => {
    const before = getComputedStyle(element, "::before");
    return { height: parseFloat(before.height), listHeight: element.getBoundingClientRect().height };
  });
  expect(gutter.height).toBeGreaterThan(0);
  expect(Math.abs(gutter.height - gutter.listHeight)).toBeLessThanOrEqual(1);

  const measured = await measureRails(page);
  for (const rail of measured.rails) {
    expect(Math.abs(rail.width - measured.gutter), rail.id).toBeLessThanOrEqual(1);
  }
});

test("the spine draws the length of the list under the time sort, and not under another sort", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await openDiscovery(page);
  const spine = () =>
    list(page).evaluate((element) => {
      const after = getComputedStyle(element, "::after");
      return {
        drawn: after.content !== "none" && after.display !== "none",
        height: parseFloat(after.height),
        listHeight: element.getBoundingClientRect().height,
      };
    });

  const timeSorted = await spine();
  expect(timeSorted.drawn).toBe(true);
  expect(Math.abs(timeSorted.height - timeSorted.listHeight)).toBeLessThanOrEqual(1);

  await page.goto("/?sort=name");
  await expect(page.getByRole("link", { name: /^Texture Net soon\b/ })).toBeVisible();
  expect((await spine()).drawn).toBe(false);
});

test("a node is filled with the live colour on a live row only", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await openDiscovery(page);
  const nodeFill = (name: RegExp) =>
    page
      .getByRole("link", { name })
      .evaluate((link) => {
        const row = link.closest<HTMLElement>('[role="row"]');
        if (row === null) {
          throw new Error("no row");
        }
        const after = getComputedStyle(row, "::after");
        return { drawn: after.content !== "none" && after.display !== "none", fill: after.backgroundColor };
      });
  const colour = (token: string) =>
    page.evaluate((name) => {
      const probe = document.createElement("span");
      probe.style.backgroundColor = `var(${name})`;
      document.body.append(probe);
      const value = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return value;
    }, token);

  const live = await nodeFill(/^Texture Net live\b/);
  const upcoming = await nodeFill(/^Texture Net soon\b/);
  expect(live.drawn).toBe(true);
  expect(upcoming.drawn).toBe(true);
  expect(live.fill).toBe(await colour("--live-dot"));
  expect(upcoming.fill).toBe(await colour("--surface-2"));
});

test("on a phone the gutter draws alone, with no spine and no nodes", async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 800 });
  await openDiscovery(page);
  const texture = await list(page).evaluate((element) => {
    const drawn = (style: CSSStyleDeclaration) => style.content !== "none" && style.display !== "none";
    return {
      gutter: drawn(getComputedStyle(element, "::before")) && parseFloat(getComputedStyle(element, "::before").width) > 0,
      spine: drawn(getComputedStyle(element, "::after")),
      nodes: [...element.querySelectorAll('[role="row"]')].map((row) => drawn(getComputedStyle(row, "::after"))),
    };
  });
  expect(texture.gutter).toBe(true);
  expect(texture.spine).toBe(false);
  expect(texture.nodes.length).toBeGreaterThan(0);
  expect(texture.nodes.every((drawn) => !drawn)).toBe(true);
});

for (const width of [320, 1280]) {
  test(`rail text stays inside the gutter under text spacing at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await openDiscovery(page);
    await spaceText(page);
    const measured = await measureRails(page);
    for (const rail of measured.rails) {
      expect(rail.overflow, rail.id).toBeLessThanOrEqual(0.5);
    }
  });
}

for (const width of [320, 1280]) {
  test(`at 200% text-only zoom at ${width}px the rail holds its clock, and the gutter, rows and headings keep one width`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height: 900 });
    await openDiscovery(page);
    await zoomTextOnly(page);
    const measured = await measureRails(page);
    for (const rail of measured.rails) {
      expect(rail.overflow, rail.id).toBeLessThanOrEqual(0.5);
      expect(Math.abs(rail.width - measured.gutter), rail.id).toBeLessThanOrEqual(1);
    }
    if (width >= 640) {
      for (const inset of measured.insets) {
        // The heading text sits a fixed step right of the same gutter. That
        // step is a px token, so text-only zoom does not double it.
        expect(Math.abs(inset - measured.space4 - measured.gutter)).toBeLessThanOrEqual(1);
      }
    }
  });
}
