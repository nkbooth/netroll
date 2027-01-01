// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// docs-capture: review-evidence
// Review evidence, not a docs page: the edit page's Delivery and Schedule panels when their read
// fails, while a retry is in flight, and after it succeeds. Each failure is forced in the browser
// on that one GET, so the stored config the retry reads back is the server's real answer.
import type { Locator, Page, Route } from "playwright";
import { api, closeBrowser, page, readSeed, settle, shot } from "../lib/capture.ts";

const seed = readSeed();
const editUrl = `/nets/${seed.valley}/edit`;

await api("n1cck", "PUT", `/api/net-definitions/${seed.valley}/delivery-config`, {
  emails: ["owner@example.com", "kb0xxx@example.com"],
  webhookUrl: null,
  discordWebhookUrl: null,
});
await api("n1cck", "PUT", `/api/net-definitions/${seed.valley}/schedule`, {
  kind: "recurring",
  timezone: "America/New_York",
  frequency: "weekly",
  timeOfDay: "21:30",
  weekday: "friday",
});

const p = await page("n1cck");

/** One panel's read, failed, held and released in turn by routing only its GET. */
interface Panel {
  name: string;
  readPattern: string;
  region: (p: Page) => Locator;
  saveName: string;
}

const panels: Panel[] = [
  {
    name: "delivery",
    readPattern: "**/api/net-definitions/*/delivery-config",
    region: (pg) => pg.locator("section").filter({ has: pg.getByRole("heading", { name: "Delivery", level: 2 }) }),
    saveName: "Save delivery",
  },
  {
    name: "schedule",
    readPattern: "**/api/net-definitions/*/schedule",
    region: (pg) => pg.getByRole("group", { name: "Schedule" }),
    saveName: "Save schedule",
  },
];

for (const panel of panels) {
  const region = panel.region(p);
  const save = region.getByRole("button", { name: panel.saveName });
  const retry = region.getByRole("button", { name: "Try again" });

  await p.route(panel.readPattern, (route) =>
    route.request().method() === "GET"
      ? route.fulfill({
          status: 500,
          contentType: "application/problem+json",
          body: JSON.stringify({ type: "/errors/internal", status: 500 }),
        })
      : route.continue(),
  );
  await p.goto(editUrl);
  await p.getByRole("heading", { name: "Edit net" }).waitFor();
  await region.getByRole("alert").waitFor();
  await expectDisabled(save);
  await settle(p, 1000);
  await shot(p, `${panel.name}-load-failed`, region);

  await p.unroute(panel.readPattern);
  const held: Route[] = [];
  await p.route(panel.readPattern, (route) => {
    if (route.request().method() === "GET") {
      held.push(route);
      return;
    }
    void route.continue();
  });
  await retry.click();
  await region.getByRole("status").waitFor();
  await expectDisabled(save);
  await shot(p, `${panel.name}-load-pending`, region);

  for (const route of held) {
    await route.continue();
  }
  await p.unroute(panel.readPattern);
  await expectEnabled(save);
  await settle(p, 1000);
  await shot(p, `${panel.name}-load-recovered`, region);
}

await closeBrowser();

async function expectDisabled(button: Locator): Promise<void> {
  if (!(await button.isDisabled())) {
    throw new Error(`${button.toString()} is enabled while its panel is not loaded`);
  }
}

async function expectEnabled(button: Locator): Promise<void> {
  await button.waitFor();
  for (let attempt = 0; attempt < 50; attempt += 1) {
    if (await button.isEnabled()) {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`${button.toString()} never became enabled after the retry`);
}
