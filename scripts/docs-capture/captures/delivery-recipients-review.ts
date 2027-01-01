// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// docs-capture: review-evidence
// Review evidence, not a docs page: the Delivery panel saving two of Valley's staff, refusing an
// address outside the staff with its row marked, and saving again once that row is removed; then a
// connection field the form refuses, to show the same invalid ring outside the Delivery panel.
import type { Locator } from "playwright";
import { closeBrowser, page, readSeed, settle, shot } from "../lib/capture.ts";

const seed = readSeed();
const p = await page("n1cck");
await p.goto(`/nets/${seed.valley}/edit`);
await p.getByRole("heading", { name: "Edit net" }).waitFor();
await settle(p, 1000);

const region = p.locator("section").filter({ has: p.getByRole("heading", { name: "Delivery", level: 2 }) });
const save = region.getByRole("button", { name: "Save delivery" });
const addEmail = region.getByRole("button", { name: "Add email" });
const row = (n: number): Locator => region.getByRole("textbox", { name: `Delivery email ${n}` });

for (const email of ["owner@example.com", "kb0xxx@example.com"]) {
  await addEmail.click();
  await region.locator("input[type=email]").last().fill(email);
}
expectStatus(await saveDelivery(), 200);
await settle(p, 600);
await shot(p, "delivery-recipients-staff-saved", region);

await addEmail.click();
await row(3).fill("Stranger@Example.org");
expectStatus(await saveDelivery(), 422);
await region.getByRole("alert").waitFor();
await expectMarked(row(3), true);
await expectMarked(row(1), false);
await expectMarked(row(2), false);
await expectRing(row(3), true);
await expectRing(row(1), false);
await settle(p, 600);
await shot(p, "delivery-recipients-refused", region);

await region.getByRole("button", { name: "Remove delivery email 3" }).click();
expectStatus(await saveDelivery(), 200);
await expectMarked(row(1), false);
await settle(p, 600);
await shot(p, "delivery-recipients-corrected", region);

// The first way in is HF, whose frequency is required: emptied, the form refuses it on save.
const frequency = p.getByRole("textbox", { name: "Frequency (MHz)" }).first();
await frequency.fill("");
await p.getByRole("button", { name: "Save changes" }).click();
const refusedField = p.locator('input[aria-invalid="true"]').first();
await refusedField.waitFor();
await expectRing(refusedField, true);
await settle(p, 600);
await shot(p, "connection-field-refused", p.locator("fieldset").filter({ has: refusedField }).first());

await closeBrowser();

/** Clicks Save delivery and returns the status of the PUT it sends. */
async function saveDelivery(): Promise<number> {
  const [response] = await Promise.all([
    p.waitForResponse((r) => r.url().endsWith("/delivery-config") && r.request().method() === "PUT"),
    save.click(),
  ]);
  return response.status();
}

function expectStatus(actual: number, expected: number): void {
  if (actual !== expected) {
    throw new Error(`the delivery save answered ${actual}, expected ${expected}`);
  }
}

async function expectRing(input: Locator, ringed: boolean): Promise<void> {
  const shadow = await input.evaluate((el) => getComputedStyle(el).boxShadow);
  if ((shadow !== "none") !== ringed) {
    throw new Error(`${input.toString()} box-shadow=${shadow}, expected ${ringed ? "a ring" : "none"}`);
  }
}

async function expectMarked(input: Locator, marked: boolean): Promise<void> {
  const invalid = (await input.getAttribute("aria-invalid")) === "true";
  if (invalid !== marked) {
    throw new Error(`${input.toString()} aria-invalid=${String(invalid)}, expected ${String(marked)}`);
  }
}
