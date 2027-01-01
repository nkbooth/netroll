// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Page, Route, WebSocketRoute } from "@playwright/test";

/**
 * A signed-in participant's own Check in on `/live/:id`, in a real browser: the
 * public stream echoes the check-in without the client's event id, and the page
 * still shows one row for it. Transport mocked at the browser boundary, as in
 * `participant-closed.spec.ts`.
 */

const SESSION_ID = "00000000-0000-0000-0000-0000000000ea";
const OWN = "W0ABC";
const OWN_ROW = "00000000-0000-0000-0000-00000000004d";

const hf = {
  id: "00000000-0000-0000-0000-000000001604",
  position: 0,
  kind: "hf",
  plannedFrequencyHz: 14_230_000,
  band: "20m",
  mode: "ssb",
  repeaterOffsetHz: null,
  toneMode: null,
  toneValue: null,
  node: null,
  reflector: null,
  network: null,
  talkgroup: null,
  label: null,
  detail: null,
};

function publicView() {
  return {
    id: SESSION_ID,
    lifecycle: "live",
    controlState: "active",
    connections: [hf],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 3,
    participantCount: 1,
    workingCheckInId: null,
    rosterOrderMode: "manual",
    next: null,
    roster: [
      {
        checkInId: "00000000-0000-0000-0000-00000000002a",
        callsign: "W1AW",
        addedAt: "t",
        source: "staff",
        staying: "in-and-out",
        precedence: "routine",
        version: 1,
      },
    ],
    definition: { title: "Sunday Traffic Net", connections: [hf], netCategory: "traffic", netType: "open" },
  };
}

const account = {
  id: "00000000-0000-0000-0000-0000000000c9",
  email: "participant@example.com",
  emailVerifiedAt: "2026-07-16T00:00:00Z",
  consentRequired: false,
  requiredTermsVersion: "1",
  callsign: OWN,
  displayName: "Pat",
  location: null,
  grid: null,
  avatarUrl: null,
  gravatarUrl: "https://example.com/g",
  qrzCredentialsSet: false,
  isAdmin: false,
};

/** Serves the participant, the public view and the public socket; the check-in POST echoes as redacted. */
async function serve(page: Page): Promise<void> {
  let socket: WebSocketRoute | null = null;
  await page.route(/\/api\/accounts\/me$/, (route: Route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(account) }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/live$/, (route: Route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(publicView()) }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/check-ins$/, async (route: Route) => {
    await route.fulfill({ status: 201, contentType: "application/json", body: JSON.stringify(publicView()) });
    // The public projection strips clientEventId and actorId from the echo.
    socket?.send(
      JSON.stringify({
        type: "event",
        seq: 4,
        at: "2026-07-16T00:01:00Z",
        kind: "checkin.added",
        payload: { checkInId: OWN_ROW, callsign: OWN, source: "self", staying: "in-and-out" },
      }),
    );
  });
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/live\/ws/, (ws) => {
    socket = ws;
    ws.send(JSON.stringify({ type: "next", seq: 3, next: null }));
  });
}

test("a participant's own check-in shows one row once its redacted echo lands", async ({ page }) => {
  await serve(page);
  await page.goto(`/live/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", "live");
  const roster = page.getByRole("list", { name: "Roster" });

  await page.locator("[data-action='check-in']").click();

  // Well inside the 8 s echo timeout: the echo, not the rollback, settles the row.
  await expect(roster.locator("[data-optimistic='false']").filter({ hasText: OWN })).toHaveCount(1);
  await expect(roster.getByRole("listitem").filter({ hasText: OWN })).toHaveCount(1, { timeout: 2000 });
  await expect(roster.locator("[data-optimistic='true']")).toHaveCount(0, { timeout: 2000 });
  await expect(roster.getByRole("listitem")).toHaveCount(2);
});
