// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// docs-capture: review-evidence
// Review evidence, not a docs page: the edit page's Delivery panel when its read, and then its
// save, is held in the browser and never answered. Nothing here touches the page's clock, so each
// wait is the real one, and the run fails when it does not end about ten seconds after the send.
import type { Locator, Page, Route } from "playwright";
import { api, closeBrowser, page, readSeed, settle, shot } from "../lib/capture.ts";

const EXPECTED_WAIT_MS = 10_000;
const TOLERANCE_MS = 1_500;
const WEBHOOK = "https://example.com/netroll";

const seed = readSeed();
const configPath = `/api/net-definitions/${seed.valley}/delivery-config`;
const configPattern = "**/api/net-definitions/*/delivery-config";

await api("n1cck", "PUT", configPath, {
  emails: ["owner@example.com"],
  webhookUrl: null,
  discordWebhookUrl: null,
});

const p = await page("n1cck");
const region = p
  .locator("section")
  .filter({ has: p.getByRole("heading", { name: "Delivery", level: 2 }) });
const save = region.getByRole("button", { name: "Save delivery" });

const heldRead = await holdRequests(p, "GET");
await p.goto(`/nets/${seed.valley}/edit`);
await region.getByRole("status").waitFor();
await shot(p, "read-1-waiting", region);
await expectTimeoutAlert(heldRead);
await shot(p, "read-2-timed-out", region);
await p.unroute(configPattern);
await region.getByRole("button", { name: "Try again" }).click();
await expectEnabled(save);
await settle(p, 500);
await shot(p, "read-3-recovered", region);

const webhook = region.getByLabel("Webhook URL", { exact: true });
await webhook.fill(WEBHOOK);
const heldSave = await holdRequests(p, "PUT");
await save.click();
await heldSave.first;
await shot(p, "save-1-waiting", region);
await expectTimeoutAlert(heldSave);
await shot(p, "save-2-timed-out", region);
// Long enough for a second attempt to show itself, had the client made one.
await p.waitForTimeout(EXPECTED_WAIT_MS + TOLERANCE_MS);
if (heldSave.routes.length !== 1) {
  throw new Error(`the save was sent ${heldSave.routes.length} times`);
}
if ((await webhook.inputValue()) !== WEBHOOK) {
  throw new Error("the timed-out save lost what was typed");
}
await p.unroute(configPattern);
await save.click();
await region.getByRole("alert").waitFor({ state: "detached" });
await expectEnabled(save);
await settle(p, 500);
await shot(p, "save-3-recovered", region);
const stored = (await api("n1cck", "GET", configPath)) as { webhookUrl: string | null };
if (stored.webhookUrl !== WEBHOOK) {
  throw new Error(`the repeated save stored ${String(stored.webhookUrl)}`);
}

await closeBrowser();

/** Requests of one method on the delivery config, held for good, and when the first was sent. */
interface Held {
  routes: Route[];
  first: Promise<number>;
}

async function holdRequests(pg: Page, method: string): Promise<Held> {
  const routes: Route[] = [];
  let sent: (at: number) => void;
  const first = new Promise<number>((resolve) => {
    sent = resolve;
  });
  await pg.route(configPattern, (route) => {
    if (route.request().method() !== method) {
      void route.continue();
      return;
    }
    routes.push(route);
    sent(Date.now());
  });
  return { routes, first };
}

async function expectTimeoutAlert(held: Held): Promise<void> {
  const sentAt = await held.first;
  await region.getByRole("alert").waitFor({ timeout: EXPECTED_WAIT_MS + TOLERANCE_MS });
  const waited = Date.now() - sentAt;
  console.log(`WAITED ${waited} ms`);
  if (Math.abs(waited - EXPECTED_WAIT_MS) > TOLERANCE_MS) {
    throw new Error(`the panel gave up after ${waited} ms`);
  }
}

async function expectEnabled(button: Locator): Promise<void> {
  for (let attempt = 0; attempt < 50; attempt += 1) {
    if (await button.isEnabled()) {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`${button.toString()} never became enabled`);
}
