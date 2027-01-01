// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// docs-capture: review-evidence
// Review evidence, not a docs page: every section of Profile, driven once from a loaded account to a
// deleted one. Each request's answer is checked; what the profile and QRZ saves store is checked again
// after a reload.
import { readFileSync } from "node:fs";
import type { Locator } from "playwright";
import { api, closeBrowser, latestMailId, page, readSeed, settle, shot } from "../lib/capture.ts";

// Tall enough that a crop of the whole panel is not cut off at the viewport.
const VIEWPORT = { width: 1440, height: 2000 };
const WHO = "kb0xxx";
const NEW_EMAIL = "morgan.new@example.com";

// A seeded account has no check-ins of its own. Each session is closed at once: one left open with
// no net control connected is paused, and refuses a check-in.
const { valley, sunday } = readSeed();
for (const definitionId of [valley, sunday]) {
  const { id } = (await api("n1cck", "POST", "/api/net-sessions", { definitionId })) as { id: string };
  await api(WHO, "POST", `/api/net-sessions/${id}/check-ins`, { callsign: "KB0XXX" });
  await api("n1cck", "POST", `/api/net-sessions/${id}/close`);
}

const swatch = await page(null, { width: 64, height: 64 });
await swatch.setContent('<body style="background: teal">');
const picture = { name: "me.png", mimeType: "image/png", buffer: await swatch.screenshot() };
const notAPicture = { name: "me.png", mimeType: "image/png", buffer: Buffer.from("not a picture") };

const p = await page(WHO, VIEWPORT);
p.on("pageerror", (error) => {
  throw error;
});
const button = (name: string): Locator => p.getByRole("button", { name, exact: true });
const field = (name: string): Locator => p.getByLabel(name, { exact: true });
const band = p.locator("[data-identity-band]");
const panel = p.locator("section").filter({ has: band });
const section = (heading: string): Locator =>
  panel.locator("section").filter({ has: p.getByRole("heading", { name: heading, level: 2, exact: true }) });
const picker = p.getByLabel("Choose an image");
const avatar = p.getByRole("img", { name: "Your avatar" });

await p.goto("/profile");
await ready();
expectEqual("check-ins listed", await section("Recent check-ins").getByRole("listitem").count(), 2);
await shot(p, "profile-1-loaded", panel);

await field("Display name").fill("Morgan Lee");
await field("Location").fill("Bristol, Connecticut");
await field("Grid square").fill("fn31pq");
await answered("PUT", "/me/profile", 200, () => button("Save profile").click());
await expectShown("the header", band, "Morgan Lee");
await reload();
await expectValue(field("Display name"), "Morgan Lee");
await expectValue(field("Location"), "Bristol, Connecticut");
await expectValue(field("Grid square"), "FN31pq");
await shot(p, "profile-2-fields-saved", panel);

await button("Change avatar").click();
await answered("POST", "/me/avatar", 200, () => picker.setInputFiles(picture));
await avatar.waitFor();
await poll("the uploaded picture to be drawn", () =>
  avatar.evaluate((img) => (img as HTMLImageElement).naturalWidth > 0),
);
await settle(p);
await shot(p, "profile-3-avatar-uploaded", band);
await answered("POST", "/me/avatar", 422, () => picker.setInputFiles(notAPicture));
await band.getByRole("alert").waitFor();
// A browser fires no change for a file the input still holds, so a refused one could not be picked
// again. Playwright fires it regardless, so the empty input is what to check.
expectEqual("what the picker holds", await picker.inputValue(), "");
await button("Change avatar").click();
await picker.waitFor({ state: "detached" });
await button("Change avatar").click();
await band.getByRole("alert").waitFor();
await avatar.waitFor();
await shot(p, "profile-4-avatar-refused-reopened", band);
await answered("DELETE", "/me/avatar", 200, () => button("Remove avatar").click());
await avatar.waitFor({ state: "detached" });
await button("Remove avatar").waitFor({ state: "detached" });
await shot(p, "profile-5-avatar-removed", band);
await button("Change avatar").click();

const callsigns = section("Callsign");
await button("Change callsign").click();
await field("Callsign").fill("NOPE");
await answered("PUT", "/me/callsign", 400, () => button("Save callsign").click());
await callsigns.getByRole("alert").waitFor();
await shot(p, "profile-6-callsign-refused", callsigns);
await button("Cancel").click();
await field("Callsign").waitFor({ state: "detached" });
await button("Change callsign").click();
await expectValue(field("Callsign"), "");
await callsigns.getByRole("alert").waitFor();
await field("Callsign").fill("kc0xxx");
await answered("PUT", "/me/callsign", 200, () => button("Save callsign").click());
await expectShown("the header", band, "KC0XXX");
await poll("focus on Change callsign", () =>
  button("Change callsign").evaluate((control) => control === document.activeElement),
);
await shot(p, "profile-7-callsign-changed", [band, callsigns], { keepFocus: true });

const email = section("Email");
await field("New email").fill(NEW_EMAIL);
await answered("POST", "/me/email-change", 202, () => button("Send confirmation link").click());
await expectShown("the email section", email, NEW_EMAIL);
await latestMailId(NEW_EMAIL);
await shot(p, "profile-8-email-link-sent", email);
await button("Use a different address").click();
await expectValue(field("New email"), NEW_EMAIL);

const qrz = section("QRZ lookup credentials");
await storeCredentials("KC0XXX", "first-password", "Save credentials");
await button("Clear").waitFor();
await shot(p, "profile-9-qrz-stored", qrz);
await storeCredentials("KC0XXX", "second-password", "Replace credentials");
await reload();
await button("Replace credentials").waitFor();
await expectValue(field("QRZ password"), "");
await answered("DELETE", "/me/qrz-credentials", 204, () => button("Clear").click());
await button("Clear").waitFor({ state: "detached" });
await button("Save credentials").waitFor();
await shot(p, "profile-10-qrz-cleared", qrz);

const [download] = await Promise.all([
  p.waitForEvent("download"),
  p.getByRole("link", { name: "Download your data", exact: true }).click(),
]);
expectEqual("the file's name", download.suggestedFilename(), "netroll-data-export.json");
const exported = readFileSync(await download.path(), "utf8");
JSON.parse(exported);
expectEqual("the callsign is in the file", exported.includes("KC0XXX"), true);
console.log("STEP download netroll-data-export.json");

await button("Delete account").click();
await button("Keep my account").click();
await button("Delete account").click();
await button("Confirm deletion").waitFor();
await shot(p, "profile-11-delete-asked", panel);
await answered("DELETE", "/accounts/me", 204, () => button("Confirm deletion").click());
await p.waitForURL(/\/sign-in$/);
await settle(p);
await shot(p, "profile-12-signed-out", p.locator("body"));

await closeBrowser();

async function storeCredentials(callsign: string, password: string, control: string): Promise<void> {
  await field("QRZ callsign").fill(callsign);
  await field("QRZ password").fill(password);
  await answered("PUT", "/me/qrz-credentials", 204, () => button(control).click());
  await expectValue(field("QRZ callsign"), "");
  await expectValue(field("QRZ password"), "");
}

/** Does `act` and requires the `method` request it sends to `path` to answer `status`. */
async function answered(
  method: string,
  path: string,
  status: number,
  act: () => Promise<void>,
): Promise<void> {
  const [response] = await Promise.all([
    p.waitForResponse((r) => new URL(r.url()).pathname.endsWith(path) && r.request().method() === method),
    act(),
  ]);
  expectEqual(`${method} ${path}`, response.status(), status);
  console.log(`STEP ${method} ${path} ${status}`);
}

/** Waits until the account and its history have loaded. */
async function ready(): Promise<void> {
  await button("Save profile").waitFor();
  await section("Recent check-ins").getByRole("listitem").first().waitFor();
  await settle(p);
}

async function reload(): Promise<void> {
  await p.reload();
  await ready();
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
