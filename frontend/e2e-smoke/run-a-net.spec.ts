// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { APIRequestContext, BrowserContext, Locator, Page } from "@playwright/test";

const MAILPIT = process.env.SMOKE_MAILPIT_URL;
const EMAIL = "net-control@example.com";
// Neither is a licensed call: a check-in looks its callsign up in the callbook,
// and a licensed one would pull its holder's data. K0XXX is licensed.
const OWNER = "KA0XXX";
const STATION = "KB0XXX";

/** Records every uncaught error and refused resource in any page of `context`. */
async function recordProblems(context: BrowserContext, problems: string[]): Promise<void> {
  // Printed at once too: a client that throws usually fails an earlier step,
  // and the last one, which asserts on the list, is then never reached.
  const record = (problem: string): void => {
    problems.push(problem);
    console.error(problem);
  };
  context.on("weberror", (webError) => record(`uncaught: ${webError.error().message}`));
  await context.exposeBinding("reportViolation", (_source, violation: string) => {
    record(`Content-Security-Policy: ${violation}`);
  });
  await context.addInitScript(() => {
    document.addEventListener("securitypolicyviolation", (event) => {
      const { reportViolation } = window as unknown as { reportViolation: (violation: string) => void };
      reportViolation(`${event.violatedDirective} refused ${event.blockedURI}`);
    });
  });
}

/** The sign-in link in the newest message to `email`, or `null` before one arrives. */
async function mailedLink(request: APIRequestContext, email: string): Promise<string | null> {
  const search = await request.get(`${MAILPIT}/api/v1/search`, { params: { query: `to:${email}` } });
  const { messages } = (await search.json()) as { messages: { ID: string }[] };
  if (messages.length === 0) return null;
  const message = await request.get(`${MAILPIT}/api/v1/message/${messages[0].ID}`);
  const { Text } = (await message.json()) as { Text: string };
  return /https?:\/\/\S+\/auth\/verify\?token=[\w-]+/.exec(Text)?.[0] ?? null;
}

async function signIn(page: Page, request: APIRequestContext): Promise<void> {
  const shell = await page.goto("/sign-in");
  // With no policy sent, "nothing broke the policy" would hold of anything.
  expect(shell?.headers()["content-security-policy"]).toBeDefined();
  await page.getByLabel("Email").fill(EMAIL);
  await page.getByRole("button", { name: /sign-in link/i }).click();
  let link: string | null = null;
  await expect.poll(async () => (link = await mailedLink(request, EMAIL)), { timeout: 15_000 }).not.toBeNull();
  await page.goto(link!);
  // The page waits for a click, so a mail scanner that opens the link does not spend it.
  await page.getByRole("main").getByRole("button", { name: "Sign in", exact: true }).click();
}

/** The frames each socket `page` opens receives: one list per socket, in the order they opened. */
function recordFrames(page: Page): string[][] {
  const sockets: string[][] = [];
  page.on("websocket", (socket) => {
    const frames: string[] = [];
    sockets.push(frames);
    socket.on("framereceived", ({ payload }) => frames.push(payload.toString()));
  });
  return sockets;
}

/** Whether `frame` is the event that adds the station, and not a snapshot that already holds it. */
function addsTheStation(frame: string): boolean {
  const { type, kind, payload } = JSON.parse(frame) as { type: string; kind?: string; payload?: { callsign?: string } };
  return type === "event" && kind === "checkin.added" && payload?.callsign === STATION;
}

/** The body the server answers `page`'s own session with. */
async function serverSays<T>(page: Page, path: string): Promise<T> {
  const response = await page.request.get(path);
  expect(response.status(), path).toBe(200);
  return (await response.json()) as T;
}

const connection = (page: Page): Locator => page.getByTestId("connection-status");
const stationRows = (page: Page): Locator => page.locator("[data-callsign]").filter({ hasText: STATION });

test("a net runs from sign-in to close against the real server", async ({ page, browser, request, baseURL }) => {
  const problems: string[] = [];
  await recordProblems(page.context(), problems);

  await test.step("sign in by the mailed link", () => signIn(page, request));

  await test.step("accept the terms", async () => {
    await page.waitForURL(`${baseURL}/consent`);
    await page.getByRole("checkbox").first().waitFor();
    for (const box of await page.getByRole("checkbox").all()) await box.check();
    await page.getByRole("button", { name: /agree/i }).click();
    await page.waitForURL(`${baseURL}/`);
    expect(await serverSays(page, "/api/accounts/me")).toMatchObject({ email: EMAIL, consentRequired: false });
  });

  await test.step("reserve a callsign", async () => {
    await page.goto("/profile");
    await page.getByLabel("Callsign", { exact: true }).fill(OWNER);
    await page.getByRole("button", { name: "Save callsign" }).click();
    await page.getByRole("button", { name: /change callsign/i }).waitFor();
    expect(await serverSays(page, "/api/accounts/me")).toMatchObject({ callsign: OWNER });
  });

  await test.step("create a net", async () => {
    await page.goto("/nets/new");
    await page.getByLabel(/title/i).first().fill("Smoke Test Net");
    await page.getByLabel("Frequency (MHz)").fill("7.230");
    await page.getByRole("button", { name: "Create net" }).click();
    await page.waitForURL(/\/nets\/[0-9a-f-]{36}\/edit$/);
    const [netId] = new URL(page.url()).pathname.split("/").slice(2);
    expect(await serverSays(page, `/api/net-definitions/${netId}`)).toMatchObject({ id: netId });
  });

  await test.step("start it", async () => {
    await page.getByRole("button", { name: "Start Net" }).click();
    await page.waitForURL(/\/net-sessions\/[0-9a-f-]{36}$/);
    await expect(connection(page)).toHaveAttribute("data-state", "live");
  });
  const sessionId = page.url().split("/").pop()!;
  const session = `/api/net-sessions/${sessionId}`;

  const signedOut = await browser.newContext();
  await recordProblems(signedOut, problems);
  const observer = await signedOut.newPage();
  const observerSockets = recordFrames(observer);
  await test.step("watch it signed out", async () => {
    await observer.goto(`/live/${sessionId}`);
    // Live means the socket has delivered its snapshot. A check-in made any
    // earlier could be in that snapshot, and the row would prove no event.
    await expect(connection(observer)).toHaveAttribute("data-state", "live");
    await expect(stationRows(observer)).toHaveCount(0);
  });

  await test.step("check a station in", async () => {
    const bar = page.getByRole("form", { name: /check in or run an action/i }).getByRole("combobox");
    await bar.fill(STATION);
    await bar.press("Enter");
    await expect(stationRows(observer)).toHaveCount(1);
    // The row alone does not say how it came: the client refills a dropped
    // socket over HTTP, or from the next socket's snapshot.
    const delivered = observerSockets.map((frames) => frames.filter(addsTheStation).length);
    expect(delivered).toEqual([1]);
    expect(await serverSays(page, session)).toMatchObject({ lifecycle: "live", roster: [{ callsign: STATION }] });
  });

  await test.step("close it", async () => {
    await page.getByRole("button", { name: "Session", exact: true }).click();
    await page.getByRole("menuitem", { name: /close net/i }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Close net" }).click();
    await expect
      .poll(async () => (await serverSays<{ lifecycle: string }>(page, session)).lifecycle)
      .toBe("closed");
    // Both pages have rendered the closed net before the last step looks for errors.
    await expect(observer.locator("[data-closed-tag]")).toBeVisible();
    await expect(page.locator("[data-closed-line]")).toBeVisible();
  });

  await test.step("no page threw or broke the content security policy", () => {
    expect(problems).toEqual([]);
  });
});
