// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// docs/nets/configure-delivery.md: the Delivery panel empty, filled, saved and reloaded, then
// the summary mail a closed session sends to it. Run through run.sh on a fresh seed: it saves a
// delivery config on the seeded Valley net and starts and closes one session of it.
import { MAILPIT_URL, api, closeBrowser, latestMailId, page, readSeed, settle, shot } from "../lib/capture.ts";

const seed = readSeed();
const editUrl = `/nets/${seed.valley}/edit`;
// Both are Valley's staff: the owner, and KB0XXX, whom the seed gave a role on a session.
const DELIVERY_EMAILS = ["owner@example.com", "kb0xxx@example.com"];

const p = await page("n1cck");
const openEditPage = async (): Promise<void> => {
  await p.goto(editUrl);
  await p.getByRole("heading", { name: "Edit net" }).waitFor();
  await settle(p, 1000);
};
const heading = p.getByRole("heading", { name: "Delivery", level: 2 });
const save = p.getByRole("button", { name: "Save delivery" });
const addEmail = p.getByRole("button", { name: "Add email" });
const webhook = p.getByRole("textbox", { name: "Webhook URL", exact: true });
const discord = p.getByRole("textbox", { name: "Discord webhook URL" });

await openEditPage();
await shot(p, "configure-delivery-step-1", [heading, save]);

for (const email of DELIVERY_EMAILS) {
  await addEmail.click();
  await p.locator("input[type=email]").last().fill(email);
}
await shot(p, "configure-delivery-step-2", [heading, addEmail]);

await webhook.fill("https://example.net/netroll/summary");
await discord.fill("https://example.com/api/webhooks/000000000000000000/placeholder-token");
await save.click();
await p.getByTestId("webhook-secret-reveal").waitFor();

// Steps 3 to 5 show the stored config as a reload reads it back, not the form as typed, and
// without the reveal-once secret panel the save just opened.
await openEditPage();
await shot(p, "configure-delivery-step-3", [p.getByText("Webhook URL", { exact: true }), webhook], { pad: 6 });
await shot(p, "configure-delivery-step-4", [
  p.getByText("Discord webhook URL", { exact: true }),
  p.getByText(/Discord webhook URL is a credential/),
], { pad: 6 });
await shot(p, "configure-delivery-step-5", [heading, save]);

// Verify: one short session of the net, closed, and the summary mail it sends.
const session = (await api("n1cck", "POST", "/api/net-sessions", { definitionId: seed.valley })) as { id: string };
for (const callsign of ["KC0XXX", "KD0XXX"]) {
  await api("n1cck", "POST", `/api/net-sessions/${session.id}/check-ins`, { callsign });
}
// Each recipient already holds its sign-in mail, so wait for one newer than that.
const signInMailId = await latestMailId(DELIVERY_EMAILS[0]);
await api("n1cck", "POST", `/api/net-sessions/${session.id}/close`);
const mailId = await mailAfter(DELIVERY_EMAILS[0], signInMailId);
const mail = await page(null);
await mail.goto(`${MAILPIT_URL}/view/${mailId}.html`);
await settle(mail, 1000);
await shot(mail, "configure-delivery-verify", mail.locator("body"), {
  pad: 0,
  extend: () => ({ x: 400, width: 640 }),
});

await closeBrowser();

async function mailAfter(to: string, previousId: string): Promise<string> {
  for (let attempt = 0; attempt < 40; attempt += 1) {
    const id = await latestMailId(to);
    if (id !== previousId) {
      return id;
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error(`no summary mail for ${to}`);
}
