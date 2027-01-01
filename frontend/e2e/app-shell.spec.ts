// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Locator, Page, Route } from "@playwright/test";

import {
  CALLSIGN_BANNER_LABEL,
  CALLSIGN_BANNER_LONG,
  CALLSIGN_BANNER_SHORT,
} from "../src/ui/components/callsignBannerText";
import type { CallsignBannerForm } from "../src/ui/components/callsignBannerText";
import { axeViolations } from "./support/axe";

/**
 * The app shell in a real browser: the callsign banner's look, contrast and
 * form by width, the header's Docs link and its wrapping at 320 CSS px and
 * 200% text, and the keyboard path through the header into the banner. jsdom
 * has no layout, so only a browser can see a sideways scroll or a contrast.
 */

interface AccountShape {
  readonly callsign: string | null;
  readonly isAdmin: boolean;
}

function account(shape: AccountShape) {
  return {
    id: "00000000-0000-0000-0000-0000000000a1",
    email: "operator.with.a.long.address@example.com",
    emailVerifiedAt: "2026-07-15T00:00:00Z",
    consentRequired: false,
    requiredTermsVersion: "2026-07-15",
    callsign: shape.callsign,
    displayName: null,
    location: null,
    grid: null,
    avatarUrl: null,
    gravatarUrl: "https://gravatar.invalid/avatar/abc",
    qrzCredentialsSet: false,
    isAdmin: shape.isAdmin,
  };
}

const json = (route: Route, body: unknown, status = 200): Promise<void> =>
  route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });

async function signedIn(page: Page, shape: AccountShape, theme: "dark" | "light" = "dark"): Promise<void> {
  await page.addInitScript((stored) => localStorage.setItem("netroll-theme", stored), theme);
  await page.route(/\/api\/accounts\/me$/, (route) => json(route, account(shape)));
  await page.route(/\/api\/accounts\/me\/check-ins(\?.*)?$/, (route) => json(route, { items: [], nextCursor: null }));
  await page.route(/\/api\/app-config$/, (route) =>
    json(route, { plausibleDomain: null, plausibleScriptHost: null, kofiUsername: null }),
  );
  await page.route(/\/api\/discovery(\?.*)?$/, (route) =>
    json(route, { activeNow: [], upcoming: [], applied: { sort: "time" } }),
  );
}

const banner = (page: Page): Locator => page.getByRole("region", { name: CALLSIGN_BANNER_LABEL });
const sentence = (form: CallsignBannerForm): string => form.lead + form.link + form.tail;

/**
 * Nothing in the header or the banner lies outside the viewport. `html` clips
 * sideways overflow (`index.css`), so the document's scroll width can never
 * show it: the boxes themselves are measured.
 */
async function nothingOffScreen(page: Page): Promise<void> {
  const off = await page.evaluate(() => {
    const viewport = document.documentElement.clientWidth;
    return [...document.querySelectorAll("header a, header button, header span, main > section[aria-labelledby] *")]
      .map((el) => ({ text: (el.textContent ?? "").trim().slice(0, 20), box: el.getBoundingClientRect() }))
      .filter(({ box }) => box.width > 0 && (box.left < 0 || box.right > viewport + 0.5))
      .map(({ text }) => text);
  });
  expect(off).toEqual([]);
}

for (const theme of ["dark", "light"] as const) {
  for (const [width, form] of [
    [1280, CALLSIGN_BANNER_LONG],
    [320, CALLSIGN_BANNER_SHORT],
  ] as const) {
    test(`the banner passes axe on Discovery and Profile, ${theme} theme at ${width} px`, async ({ page }) => {
      await page.setViewportSize({ width, height: 800 });
      await signedIn(page, { callsign: null, isAdmin: false }, theme);

      for (const path of ["/", "/profile"]) {
        await page.goto(path);
        await expect(banner(page)).toBeVisible();
        await expect(banner(page)).toContainText(sentence(form));
        expect(await axeViolations(page, "main"), `${path} main`).toEqual([]);
        expect(await axeViolations(page, "header"), `${path} header`).toEqual([]);
      }
    });
  }
}

interface Channels {
  readonly red: number;
  readonly green: number;
  readonly blue: number;
  readonly alpha: number;
}

// A computed colour as 0..1 channels, from either form the browser writes:
// `rgb(240, 178, 74)` / `rgba(…, 0.05)` or `color(srgb 0.94 0.7 0.29 / 0.05)`.
function channels(computed: string): Channels {
  const numbers = (computed.match(/-?\d*\.?\d+(e-?\d+)?/g) ?? []).map(Number);
  expect(numbers.length, `a colour with three or four numbers: ${computed}`).toBeGreaterThanOrEqual(3);
  const scale = computed.startsWith("rgb") ? 255 : 1;
  const [red = -1, green = -1, blue = -1, alpha = 1] = numbers;
  return { red: red / scale, green: green / scale, blue: blue / scale, alpha };
}

for (const theme of ["dark", "light"] as const) {
  test(`the banner's look in the ${theme} theme: warn wash, hairline, bold word, warn glyph, underlined link in text ink`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signedIn(page, { callsign: null, isAdmin: false }, theme);
    await page.goto("/");
    await expect(banner(page)).toBeVisible();

    const look = await banner(page).evaluate((section) => {
      const resolve = (token: string): string => {
        const probe = document.createElement("span");
        probe.style.color = `var(${token})`;
        section.append(probe);
        const color = getComputedStyle(probe).color;
        probe.remove();
        return color;
      };
      const warn = resolve("--warn");
      const text = resolve("--text");
      const border = resolve("--border");
      const label = document.getElementById(section.getAttribute("aria-labelledby") ?? "") as HTMLElement;
      const glyph = section.querySelector('[aria-hidden="true"]') as HTMLElement;
      const link = section.querySelector("a") as HTMLElement;
      const style = getComputedStyle(section);
      return {
        background: style.backgroundColor,
        borderBottom: style.borderBottomStyle,
        borderBottomWidth: style.borderBottomWidth,
        borderBottomColor: style.borderBottomColor,
        border,
        position: style.position,
        sectionColor: style.color,
        labelWeight: getComputedStyle(label).fontWeight,
        glyphColor: getComputedStyle(glyph).color,
        warn,
        text,
        linkDecoration: getComputedStyle(link).textDecorationLine,
        linkColor: getComputedStyle(link).color,
      };
    });
    expect(look.background).not.toBe("rgba(0, 0, 0, 0)");
    // The wash is the theme's warn ink at 5%, nothing stronger and no other hue.
    const wash = channels(look.background);
    const warnInk = channels(look.warn);
    expect(wash.alpha).toBeCloseTo(0.05, 3);
    expect(warnInk.alpha).toBe(1);
    for (const channel of ["red", "green", "blue"] as const) {
      expect(wash[channel]).toBeCloseTo(warnInk[channel], 2);
    }
    expect(look.borderBottom).toBe("solid");
    expect(look.borderBottomWidth).toBe("1px");
    expect(look.borderBottomColor).toBe(look.border);
    expect(look.border).not.toBe(look.text);
    expect(["fixed", "sticky"]).not.toContain(look.position);
    expect(look.labelWeight).toBe("700");
    expect(look.glyphColor).toBe(look.warn);
    expect(look.linkDecoration).toContain("underline");
    expect(look.sectionColor).toBe(look.text);
    expect(look.linkColor).toBe(look.text);
  });
}

for (const shape of [
  { callsign: "W1AW", isAdmin: true },
  { callsign: null, isAdmin: true },
] as const) {
  test(`the header wraps at 320 × 640 and nothing scrolls sideways (callsign ${shape.callsign ?? "unset"})`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: 320, height: 640 });
    await signedIn(page, shape);
    await page.goto("/");
    await expect(page.getByRole("banner").getByRole("link", { name: "Admin" })).toBeVisible();
    await expect(page.getByRole("banner").getByRole("link", { name: "Docs" })).toBeVisible();

    await nothingOffScreen(page);
  });
}

// The app sets type in px, so a doubled root font-size changes nothing; 200%
// text is measured as the browser's 200% zoom of a 1280 px window, a 640 px
// viewport, which is still the long form.
test("at 1280 px and 200% zoom the header wraps, nothing leaves the viewport and the banner keeps its long form", async ({
  page,
}) => {
  await page.setViewportSize({ width: 640, height: 400 });
  await signedIn(page, { callsign: null, isAdmin: true });
  await page.goto("/");
  await expect(banner(page)).toBeVisible();

  await nothingOffScreen(page);
  await expect(banner(page)).toContainText(sentence(CALLSIGN_BANNER_LONG));
});

test("from the wordmark, Tab walks the header links in order, then the banner's link, then the page", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await signedIn(page, { callsign: null, isAdmin: false });
  await page.goto("/");
  await expect(banner(page)).toBeVisible();

  await page.getByRole("banner").getByRole("link", { name: /^NetRoll/ }).focus();
  const reached: string[] = [];
  for (let step = 0; step < 7; step += 1) {
    await page.keyboard.press("Tab");
    reached.push(
      await page.evaluate(() => {
        const el = document.activeElement as HTMLElement;
        const where = el.closest("header") ? "header" : el.closest("section[aria-labelledby]") ? "banner" : el.closest("main") ? "page" : "other";
        return `${where}:${el.tagName.toLowerCase()}:${(el.getAttribute("aria-label") ?? el.textContent ?? "").trim()}`;
      }),
    );
  }

  expect(reached.slice(0, 4)).toEqual(["header:a:My Nets", "header:a:Profile", "header:a:Docs", "header:button:Sign out"]);
  expect(reached[4]).toMatch(/^header:button:/);
  expect(reached[5]).toBe(`banner:a:${CALLSIGN_BANNER_LONG.link}`);
  expect(reached[6]).toMatch(/^page:/);
});

test("on Profile, the banner's link moves focus to the callsign field by keyboard", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await signedIn(page, { callsign: null, isAdmin: false });
  await page.goto("/profile");
  const field = page.getByRole("textbox", { name: "Callsign", exact: true });
  await expect(field).toBeVisible();
  await expect(banner(page)).toBeVisible();

  await banner(page).getByRole("link").focus();
  await page.keyboard.press("Enter");

  await expect(field).toBeFocused();
  await page.waitForTimeout(100);
  await expect(field).toBeFocused();
});
