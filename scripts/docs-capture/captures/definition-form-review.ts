// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// docs-capture: review-evidence
// Review evidence, not a docs page: every panel of the net definition form, driven once from an empty
// create form to a cleared delivery. Each step is checked on screen; the definition, schedule and
// delivery saves are checked again after a reload.
import type { Locator } from "playwright";
import { closeBrowser, page, settle, shot } from "../lib/capture.ts";

// Tall enough that a crop of the whole card is not cut off at the viewport.
const VIEWPORT = { width: 1440, height: 2400 };
const TITLE = "River Bend Morning Net";
const EMAIL = "owner@example.com";
const WEBHOOK = "https://example.com/netroll";

const p = await page("n1cck", VIEWPORT);
const group = (name: string): Locator => p.getByRole("group", { name, exact: true });
const button = (name: string): Locator => p.getByRole("button", { name, exact: true });
const title = p.getByLabel("Title", { exact: true });
const frequency = p.getByRole("textbox", { name: "Frequency (MHz)" }).first();
const weekday = p.getByLabel("Weekday", { exact: true });
const summary = p.getByRole("region", { name: "Summary" });
const occurrences = p.getByRole("list", { name: "Upcoming occurrences" }).getByRole("listitem");
const owners = group("Owners");
const delivery = p
  .locator("section")
  .filter({ has: p.getByRole("heading", { name: "Delivery", level: 2 }) });
const email = delivery.getByLabel("Delivery email 1", { exact: true });
const webhook = delivery.getByLabel("Webhook URL", { exact: true });
const secret = delivery.getByTestId("webhook-secret-reveal");
/** The form and its rail, without the share link, whose token differs in every run. */
const card: Locator[] = [p.locator("form"), p.locator("aside").filter({ has: summary })];

await p.goto("/nets/new");
await title.fill(TITLE);
await frequency.fill("7.230");
await settle(p);
await shot(p, "form-1-create", card);
await answered("POST", "/net-definitions", 201, button("Create net"));
await p.waitForURL(/\/nets\/[^/]+\/edit$/);
await editReady();
await expectValue(title, TITLE);
await shot(p, "form-2-created", card);

await title.fill(`${TITLE} (revised)`);
await frequency.fill("7.255");
const listSaved = p.waitForResponse(
  (r) => r.url().endsWith("/connections") && r.request().method() === "PUT",
);
await answered("PUT", /\/net-definitions\/[^/]+$/, 200, button("Save changes"));
expectEqual("the connection list's status", (await listSaved).status(), 200);
await reload();
await expectValue(title, `${TITLE} (revised)`);
await expectValue(frequency, "7.255");
await expectShown("the rail's frequency", summary, "7.255");
await shot(p, "form-3-definition-saved", card);

const unscheduled = await summary.innerText();
await weekday.selectOption("friday");
await expectShown("the draft in the rail", summary, "Friday");
await answered("PUT", "/schedule", 200, button("Save schedule"));
await occurrences.first().waitFor();
await reload();
await expectValue(weekday, "friday");
await expectShown("the stored rule in the rail", summary, "Friday");
await occurrences.first().waitFor();
await shot(p, "form-4-schedule-saved", card);
await answered("DELETE", "/schedule", 204, button("Clear schedule"));
await occurrences.first().waitFor({ state: "detached" });
expectEqual("the rail after a clear", await summary.innerText(), unscheduled);
await shot(p, "form-5-schedule-cleared", card);

const callsign = p.getByLabel("Add co-owner by callsign");
await callsign.fill("KB0XXX");
await answered("POST", "/owners", 200, button("+ Add owner"));
await button("Remove KB0XXX").waitFor();
await expectValue(callsign, "");
await shot(p, "form-6-owner-added", owners);
await answered("DELETE", /\/owners\/[^/]+$/, 204, button("Remove KB0XXX"));
await button("Remove KB0XXX").waitFor({ state: "detached" });
await answered("DELETE", /\/owners\/[^/]+$/, 409, button("Remove N1CCK"));
await owners.getByRole("alert").waitFor();
await button("Remove N1CCK").waitFor();
await shot(p, "form-7-last-owner-refused", owners);

await button("Add email").click();
await email.fill(EMAIL);
await webhook.fill(WEBHOOK);
await answered("PUT", "/delivery-config", 200, button("Save delivery"));
await secret.waitFor();
if ((await secret.getByLabel("Webhook signing secret", { exact: true }).inputValue()) === "") {
  throw new Error("the revealed secret is empty");
}
await shot(p, "form-8-secret-revealed", delivery);
await reload();
await expectValue(email, EMAIL);
await expectValue(webhook, WEBHOOK);
expectEqual("reveals after a reload", await secret.count(), 0);
await shot(p, "form-9-delivery-stored", delivery);
await answered("DELETE", "/delivery-config", 204, button("Clear delivery"));
await expectValue(webhook, "");
expectEqual("emails after a clear", await delivery.locator("input[type=email]").count(), 0);
await shot(p, "form-10-delivery-cleared", delivery);

await closeBrowser();

/** Clicks `control` and requires the `method` request it sends to `path` to answer `status`. */
async function answered(
  method: string,
  path: string | RegExp,
  status: number,
  control: Locator,
): Promise<void> {
  const [response] = await Promise.all([
    p.waitForResponse((r) => {
      const { pathname } = new URL(r.url());
      const matches = typeof path === "string" ? pathname.endsWith(path) : path.test(pathname);
      return matches && r.request().method() === method;
    }),
    control.click(),
  ]);
  expectEqual(`${method} ${String(path)}`, response.status(), status);
  console.log(`STEP ${method} ${String(path)} ${status}`);
}

/** Waits until the definition and both panels have loaded. */
async function editReady(): Promise<void> {
  for (const name of ["Save changes", "Save schedule", "Save delivery"]) {
    await p.locator("button:enabled", { hasText: name }).waitFor();
  }
  await settle(p);
}

async function reload(): Promise<void> {
  await p.reload();
  await editReady();
}

async function expectValue(control: Locator, expected: string): Promise<void> {
  await poll(`${control.toString()} to hold "${expected}"`, async () => (await control.inputValue()) === expected);
}

async function expectShown(what: string, region: Locator, text: string): Promise<void> {
  await poll(`${what} to show "${text}"`, async () => (await region.innerText()).includes(text));
}

async function poll(what: string, met: () => Promise<boolean>): Promise<void> {
  for (let attempt = 0; attempt < 50; attempt += 1) {
    if (await met()) {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`waited 5 s for ${what}`);
}

function expectEqual(what: string, actual: unknown, expected: unknown): void {
  if (actual !== expected) {
    throw new Error(`${what}: ${String(actual)}, expected ${String(expected)}`);
  }
}
