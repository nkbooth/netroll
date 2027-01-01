// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// Shared helpers for the docs captures: a signed-in browser, the API and Mailpit as a seeded
// account, and a cropped screenshot. Runs inside the pinned Playwright container that
// scripts/docs-capture/run.sh starts; every path and URL below comes from that script.
import { chromium } from "playwright";
import type { Browser, BrowserContext, Locator, Page } from "playwright";
import { existsSync, readFileSync, statSync, writeFileSync } from "node:fs";

/** The app under capture. */
export const BASE_URL: string = requiredEnv("CAPTURE_BASE_URL");
/** Mailpit's web and API root, where every mail the app sends lands. */
export const MAILPIT_URL: string = requiredEnv("CAPTURE_MAILPIT_URL");
/** Session cookies and the seed record live here; screenshots go to OUT_DIR. */
export const WORK_DIR = "/w/work";
/** Where `shot` writes `<name>.png`. */
export const OUT_DIR = "/w/out";

/** A desktop viewport, the size every how-to shot is taken at unless it says otherwise. */
export const DESKTOP = { width: 1440, height: 900 } as const;
/** A phone viewport for the shots that show the narrow layout. */
export const PHONE = { width: 390, height: 844 } as const;

// mkdocs serves every PNG inline; past this size a DPR 2 shot is retaken at DPR 1.
const SIZE_CAP_BYTES = 150 * 1024;

/** The ids `seed.ts` created, keyed by the name a capture uses for them. */
export type SeedRecord = Record<string, string>;

/** Options for `shot`. */
export interface ShotOptions {
  /** CSS pixels added around the union of the targets. */
  pad?: number;
  /** Keep the focused element focused (otherwise focus and pointer move away first). */
  keepFocus?: boolean;
  /** Replace or adjust fields of the computed region. */
  extend?: (region: Region) => Partial<Region>;
}

/** A screenshot region in viewport CSS pixels. */
export interface Region {
  x: number;
  y: number;
  width: number;
  height: number;
}

// Launched on first use, not at import: the seed imports these helpers and must exit on its own.
let sharedBrowser: Promise<Browser> | null = null;

/** The one browser every capture shares, launched on first use; `closeBrowser` ends it. */
export function browser(): Promise<Browser> {
  sharedBrowser ??= chromium.launch();
  return sharedBrowser;
}

/** Reads a required environment variable, refusing to guess a default. */
export function requiredEnv(name: string): string {
  const value = process.env[name];
  if (value === undefined || value === "") {
    throw new Error(`${name} is not set; run captures through scripts/docs-capture/run.sh`);
  }
  return value;
}

/** Reads the seed record `seed.ts` wrote. */
export function readSeed(): SeedRecord {
  return JSON.parse(readFileSync(`${WORK_DIR}/seed.json`, "utf8")) as SeedRecord;
}

/** Writes the seed record for captures to read. */
export function writeSeed(record: SeedRecord): void {
  writeFileSync(`${WORK_DIR}/seed.json`, JSON.stringify(record, null, 2));
}

/** The session cookie saved for `who` (a lowercase callsign), as `name=value`. */
export function cookieFor(who: string): string {
  return readFileSync(`${WORK_DIR}/${who}.cookie`, "utf8").trim();
}

/** Saves `who`'s session cookie (`name=value`). */
export function saveCookie(who: string, cookie: string): void {
  writeFileSync(`${WORK_DIR}/${who}.cookie`, cookie);
}

/** A browser context signed in as `who`, or signed out when `who` is null. */
export async function context(
  who: string | null,
  viewport: { width: number; height: number } = DESKTOP,
): Promise<BrowserContext> {
  const ctx = await (await browser()).newContext({
    baseURL: BASE_URL,
    viewport,
    deviceScaleFactor: 2,
    colorScheme: "dark",
    // The container defaults to UTC; the docs describe an operator in New York.
    timezoneId: "America/New_York",
    locale: "en-US",
  });
  if (who !== null) {
    const [name, value] = splitCookie(cookieFor(who));
    // The `__Host-` cookie is accepted only in this shape; the `url:` form is refused.
    await ctx.addCookies([
      { name, value, domain: "localhost", path: "/", secure: true, httpOnly: true, sameSite: "Lax" },
    ]);
  }
  return ctx;
}

/** A new page in a fresh context for `who`. */
export async function page(
  who: string | null,
  viewport: { width: number; height: number } = DESKTOP,
): Promise<Page> {
  const ctx = await context(who, viewport);
  return ctx.newPage();
}

/** Waits for the network to go quiet, then `ms` more for transitions to finish. */
export async function settle(p: Page, ms = 600): Promise<void> {
  // A page holding a WebSocket or a poll never reaches networkidle; the pause still applies.
  await p.waitForLoadState("networkidle", { timeout: 5_000 }).catch(() => undefined);
  await p.waitForTimeout(ms);
}

/**
 * Screenshots the union of `targets` plus `pad` to OUT_DIR/<name>.png and returns the path.
 * Retakes at one device pixel per CSS pixel when the DPR 2 image is over the size cap.
 */
export async function shot(
  p: Page,
  name: string,
  targets: Locator | Locator[],
  { pad = 16, keepFocus = false, extend }: ShotOptions = {},
): Promise<string> {
  if (!keepFocus) {
    await blurAway(p);
  }
  await p.waitForTimeout(250);
  const computed = await unionBox(p, Array.isArray(targets) ? targets : [targets], pad);
  const region = extend === undefined ? computed : { ...computed, ...extend(computed) };
  const path = `${OUT_DIR}/${name}.png`;
  await p.screenshot({ path, clip: region, animations: "disabled", caret: "initial" });
  let size = statSync(path).size;
  let dpr = 2;
  if (size > SIZE_CAP_BYTES) {
    await retakeAtDprOne(p, region, path);
    size = statSync(path).size;
    dpr = 1;
  }
  console.log(`SHOT ${name}.png ${size} dpr${dpr} ${region.width}x${region.height}`);
  return path;
}

/** Whether OUT_DIR already holds `<name>.png`. */
export function exists(name: string): boolean {
  return existsSync(`${OUT_DIR}/${name}.png`);
}

/** Calls the API as `who` and returns the parsed body (null for an empty one). */
export async function api(
  who: string,
  method: string,
  path: string,
  body?: unknown,
): Promise<unknown> {
  const headers: Record<string, string> = { Cookie: cookieFor(who) };
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
  }
  const res = await fetch(BASE_URL + path, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  if (!res.ok) {
    throw new Error(`${method} ${path} -> ${res.status} ${text}`);
  }
  return text === "" ? null : (JSON.parse(text) as unknown);
}

/** The id of the newest mail to `to`, waiting up to 20 s for it to arrive. */
export async function latestMailId(to: string): Promise<string> {
  for (let attempt = 0; attempt < 40; attempt += 1) {
    const res = await fetch(`${MAILPIT_URL}/api/v1/search?query=to:${encodeURIComponent(to)}&limit=1`);
    const list = (await res.json()) as { messages: Array<{ ID: string }> };
    const latest = list.messages[0];
    if (latest !== undefined) {
      return latest.ID;
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error(`no mail for ${to}`);
}

/** Closes the shared browser; every capture ends with it. */
export async function closeBrowser(): Promise<void> {
  if (sharedBrowser !== null) {
    await (await sharedBrowser).close();
  }
}

function splitCookie(cookie: string): [string, string] {
  const at = cookie.indexOf("=");
  if (at <= 0) {
    throw new Error("a saved cookie is not name=value");
  }
  return [cookie.slice(0, at), cookie.slice(at + 1)];
}

async function blurAway(p: Page): Promise<void> {
  await p.evaluate(() => {
    if (document.activeElement instanceof HTMLElement) {
      document.activeElement.blur();
    }
  });
  const viewport = p.viewportSize() ?? DESKTOP;
  await p.mouse.move(viewport.width - 2, viewport.height - 2);
}

async function unionBox(p: Page, targets: Locator[], pad: number): Promise<Region> {
  for (const target of targets) {
    await target.first().scrollIntoViewIfNeeded();
  }
  const boxes: Region[] = [];
  for (const target of targets) {
    const box = await target.first().boundingBox();
    if (box === null) {
      throw new Error(`no box for ${target.toString()}`);
    }
    boxes.push(box);
  }
  const viewport = p.viewportSize() ?? DESKTOP;
  const x0 = Math.max(0, Math.min(...boxes.map((b) => b.x)) - pad);
  const y0 = Math.max(0, Math.min(...boxes.map((b) => b.y)) - pad);
  const x1 = Math.min(viewport.width, Math.max(...boxes.map((b) => b.x + b.width)) + pad);
  const y1 = Math.min(viewport.height, Math.max(...boxes.map((b) => b.y + b.height)) + pad);
  return {
    x: Math.round(x0),
    y: Math.round(y0),
    width: Math.round(x1 - x0),
    height: Math.round(y1 - y0),
  };
}

// Playwright re-applies its own device metrics to `screenshot`, so the DPR 1 retake goes
// through CDP with an explicit scale.
async function retakeAtDprOne(p: Page, region: Region, path: string): Promise<void> {
  const cdp = await p.context().newCDPSession(p);
  const scroll = await p.evaluate(() => ({ x: window.scrollX, y: window.scrollY }));
  const { data } = (await cdp.send("Page.captureScreenshot", {
    format: "png",
    clip: { x: region.x + scroll.x, y: region.y + scroll.y, width: region.width, height: region.height, scale: 1 },
  })) as { data: string };
  writeFileSync(path, Buffer.from(data, "base64"));
  await cdp.detach();
}
