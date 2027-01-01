// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { expect, test } from "@playwright/test";
import type { Route, WebSocketRoute } from "@playwright/test";

import { axeViolations } from "./support/axe";

/**
 * Browser reconnect/real-time E2E. Drives the REAL client in a real chromium:
 * it loads the live-session page, confirms `live`,
 * severs the socket, appends events during the gap, and asserts the browser's
 * recovered roster equals the authoritative fold with `ConnectionStatus`
 * transitioning live → catching-up → live and NO manual refresh.
 *
 * The transport is mocked at the browser boundary (Playwright WebSocket + HTTP
 * route interception) so the choreography is deterministic. The real server is
 * behind a browser in `e2e-smoke/`, which drops no socket: a reconnect against
 * it is proved only by the backend's own tests.
 */

const SESSION_ID = "00000000-0000-0000-0000-0000000000e2";

const definition = {
  title: "Sunday Traffic Net",
  plannedFrequencyHz: 14_230_000,
  band: "20m",
  mode: "ssb",
  netCategory: "traffic",
  netType: "open",
};

function summary(latestSeq: number, roster: unknown[]) {
  return {
    id: SESSION_ID,
    definitionId: "00000000-0000-0000-0000-000000000007",
    definitionVersion: 3,
    lifecycle: "live",
    operatingFrequencyHz: 14_250_000,
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq,
    participantCount: roster.length,
    roster,
    definition,
  };
}

function checkinFrame(seq: number, id: string, callsign: string) {
  return {
    type: "event",
    seq,
    kind: "checkin.added",
    at: "2026-07-16T00:00:05Z",
    payload: { checkInId: id, callsign },
  };
}

const W1AW = "00000000-0000-0000-0000-00000000002a";
const N1CCK = "00000000-0000-0000-0000-00000000002b";

test("recovers roster and connection state across a dropped socket, no refresh", async ({
  page,
}) => {
  // The HTTP self-gating snapshot: a live session with an empty roster.
  await page.route(/\/api\/net-sessions\/[^/]+$/, (route: Route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify(summary(1, [])),
    }),
  );

  // The HTTP catch-up gap: the two check-ins that landed during the outage —
  // this is the server's authoritative fold the recovered client must match.
  await page.route(/\/api\/net-sessions\/[^/]+\/events/, (route: Route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify([
        checkinFrame(2, W1AW, "W1AW"),
        checkinFrame(3, N1CCK, "N1CCK"),
      ]),
    }),
  );

  // The mocked WS transport. The fresh socket seeds via a snapshot then goes
  // live; we keep a handle to sever it. The resume socket (?since=3) opens
  // already caught-up.
  const freshSockets: Array<{ close: () => void }> = [];
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/ws/, (ws) => {
    const url = ws.url();
    if (url.includes("since=")) {
      // Resume socket: no snapshot; the client goes live on open.
      return;
    }
    // Fresh socket: seed with a snapshot; the client transitions to live.
    ws.send(JSON.stringify({ type: "snapshot", session: summary(1, []) }));
    freshSockets.push({ close: () => ws.close() });
  });

  await page.goto(`/net-sessions/${SESSION_ID}`);

  const status = page.getByTestId("connection-status");
  // The live stream confirmed via the WS snapshot.
  await expect(status).toHaveAttribute("data-state", "live");

  // Sever the socket mid-session.
  expect(freshSockets.length).toBeGreaterThan(0);
  freshSockets[0].close();

  // The connection status actually transitions THROUGH catching-up, not
  // just live-before/live-after — a regression that skipped the intermediate
  // state entirely must fail this.
  await expect(status).toHaveAttribute("data-state", "catching-up");

  // The client recovers on its own: HTTP catch-up → resume WS → live. The
  // recovered roster equals the authoritative fold (both check-ins, in order).
  await expect(status).toHaveAttribute("data-state", "live");
  // Each row also carries the operator console's source badge/staying/
  // precedence chips plus a report cell that renders an em-dash
  // when unreported, all in the same mono face — so assert on the callsign
  // cell by name rather than on `.mono` or the row's full text
  // (LiveSessionPage.test.tsx does the same).
  const callsigns = page.getByRole("grid").locator("[data-callsign]");
  await expect(callsigns).toHaveText(["W1AW", "N1CCK"]);

  // Never a manual-refresh prompt in any connection state.
  await expect(page.getByText(/refresh/i)).toHaveCount(0);
});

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

function consoleRow(checkInId: string, callsign: string) {
  return {
    checkInId,
    callsign,
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: "00000000-0000-0000-0000-0000000000c8",
    source: "staff",
    staying: "in-and-out",
    precedence: "routine",
    worked: false,
    outcome: "none",
    attempts: 0,
    outcomeHistory: [],
    version: 1,
    corrections: [],
  };
}

function consoleSummary() {
  return {
    id: SESSION_ID,
    definitionId: "00000000-0000-0000-0000-000000000007",
    definitionVersion: 3,
    lifecycle: "live",
    connections: [hf],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 1,
    participantCount: 0,
    workingCheckInId: null,
    netNote: null,
    controlState: "active",
    rosterOrderMode: "manual",
    viewerRole: "net-control",
    round: 1,
    rollSeq: 1,
    orderSeq: 1,
    arranged: false,
    next: W1AW,
    roundComplete: false,
    roster: [consoleRow(W1AW, "W1AW"), consoleRow(N1CCK, "N1CCK")],
    definition: { title: "Sunday Traffic Net", connections: [hf], netCategory: "traffic", netType: "open" },
  };
}

// The alert channel's timing, as the client's queue exports it: a window, a
// hold, and the gap between emptying a region and writing it.
const ALERT_WINDOW_MS = 1_000;
const ALERT_HOLD_MS = 4_000;
const CLEAR_THEN_WRITE_MS = 100;

test("another operator's Emergency is alerted inside the open detail modal, then on the page once it closes", async ({
  page,
}) => {
  // A real browser routes the alert to the dialog's copy and then the page's,
  // and chromium's axe passes with each written. Whether a screen reader
  // reaches a copy is not provable here: that is the manual matrix.
  await page.clock.install();
  await page.route(/\/api\/net-sessions\/[^/]+$/, (route: Route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(consoleSummary()) }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/roles$/, (route: Route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: "[]" }),
  );
  await page.route(/\/api\/net-sessions\/[^/]+\/check-ins\/[^/]+\/lock$/, (route: Route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" }),
    }),
  );
  await page.route(/\/api\/accounts\/me$/, (route: Route) =>
    route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({
        id: "00000000-0000-0000-0000-0000000000c8",
        email: "nc@example.com",
        emailVerifiedAt: "2026-07-16T00:00:00Z",
        consentRequired: false,
        requiredTermsVersion: "1",
        callsign: "N1CCK",
      }),
    }),
  );
  let socket: WebSocketRoute | null = null;
  await page.routeWebSocket(/\/api\/net-sessions\/[^/]+\/ws/, (ws) => {
    socket = ws;
    ws.send(JSON.stringify({ type: "snapshot", session: consoleSummary() }));
  });
  let seq = 1;
  const emergency = (checkInId: string, callsign: string): void => {
    seq += 1;
    socket?.send(
      JSON.stringify({
        type: "event",
        seq,
        actorId: "00000000-0000-0000-0000-0000000000ff",
        at: "2026-07-16T00:05:00Z",
        kind: "checkin.updated",
        payload: { checkInId, callsign, staying: "in-and-out", precedence: "emergency" },
      }),
    );
  };

  await page.goto(`/net-sessions/${SESSION_ID}`);
  await expect(page.getByTestId("connection-status")).toHaveAttribute("data-state", "live");
  const pageAlert = page.locator('[data-channel="4"]:not([role="dialog"] *)');
  await expect(pageAlert).toHaveCount(1);
  await expect(pageAlert).toHaveText("");

  await page.getByRole("grid").locator(`[data-grid-row="${N1CCK}"][data-grid-column="4"]`).focus();
  await page.keyboard.press("Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  const dialogAlert = dialog.locator('[data-channel="4"]');
  await expect(dialogAlert).toHaveText("");

  emergency(W1AW, "W1AW");
  await page.clock.runFor(ALERT_WINDOW_MS + CLEAR_THEN_WRITE_MS + 50);
  await expect(dialogAlert).toContainText("W1AW");
  await expect(pageAlert).toHaveText("");
  expect(await axeViolations(page, "body")).toEqual([]);

  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  emergency(N1CCK, "N1CCK");
  await page.clock.runFor(ALERT_HOLD_MS + ALERT_WINDOW_MS + CLEAR_THEN_WRITE_MS + 50);
  await expect(pageAlert).toContainText("N1CCK");
  expect(await axeViolations(page, "main")).toEqual([]);
});
