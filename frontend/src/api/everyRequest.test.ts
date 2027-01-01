// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as abuse from "../features/abuse/abuseApi";
import * as admin from "../features/admin/adminApi";
import * as appConfig from "../features/appConfig/appConfigApi";
import * as auth from "../features/auth/authApi";
import * as botMitigation from "../features/botMitigation/botMitigation";
import * as consent from "../features/consent/consentApi";
import * as discovery from "../features/discovery/discoveryApi";
import * as favorites from "../features/nets/favoritesApi";
import * as nets from "../features/nets/netsApi";
import * as accountDeletion from "../features/profile/accountDeletionApi";
import * as callsign from "../features/profile/callsignApi";
import * as checkInHistory from "../features/profile/checkInHistoryApi";
import * as emailChange from "../features/profile/emailChangeApi";
import * as profile from "../features/profile/profileApi";
import * as qrz from "../features/profile/qrzCredentialsApi";
import * as session from "../features/session/sessionApi";
import { hangingBody, routedFetch } from "../test/hangingFetch";
import { track } from "../test/trackSettling";
import type { Outcome } from "../test/trackSettling";
import { jsonResponse } from "../test/fetchStubs";

// Written out, not imported: the bounds are what these rows check.
const DEFAULT_BOUND = 10_000;
const SLOW_BOUND = 25_000;

interface Row {
  readonly call: () => Promise<unknown>;
  /** Method and URL, as sent. */
  readonly sends: string;
  /** The JSON body, or `"multipart"`; absent when the request has no body. */
  readonly body?: object | "multipart";
  readonly bound?: number;
  /** Set when the call resolves at its bound instead of rejecting. */
  readonly fallsBackTo?: { readonly value: unknown };
  /** How many attempts it makes against a server that never answers, each with the bound. */
  readonly attempts?: number;
  /** A success carries no body, so there is none to wait for. */
  readonly answersNothing?: true;
}

const scalarFields = { title: "Net" };
const schedule = { kind: "one-off", timezone: "UTC" };
const delivery = { emails: [], webhookUrl: null, discordWebhookUrl: null };
const mitigation = { hpField: "", formToken: "t" };

// Keyed by module path under `features/`, then by exported name.
const REQUESTS: Readonly<Record<string, Readonly<Record<string, Row>>>> = {
  "abuse/abuseApi": {
    submitAbuseReport: {
      call: () => abuse.submitAbuseReport({ body: "b" }, mitigation),
      sends: "POST /api/abuse-reports",
      body: { body: "b", ...mitigation },
      answersNothing: true,
    },
  },
  "admin/adminApi": {
    fetchAbuseReports: { call: () => admin.fetchAbuseReports("c"), sends: "GET /api/admin/abuse-reports?cursor=c" },
    resolveAbuseReport: {
      call: () => admin.resolveAbuseReport("r"),
      sends: "POST /api/admin/abuse-reports/r/resolve",
      answersNothing: true,
    },
    fetchAuditLog: {
      call: () => admin.fetchAuditLog({ actor: "a" }),
      sends: "GET /api/admin/audit-log?actor=a",
    },
    searchObjects: { call: () => admin.searchObjects("w1aw"), sends: "GET /api/admin/search?q=w1aw" },
    disableAccount: {
      call: () => admin.disableAccount("a"),
      sends: "POST /api/admin/accounts/a/disable",
      answersNothing: true,
    },
    reenableAccount: {
      call: () => admin.reenableAccount("a"),
      sends: "POST /api/admin/accounts/a/reenable",
      answersNothing: true,
    },
  },
  "appConfig/appConfigApi": {
    fetchAppConfig: {
      call: () => appConfig.fetchAppConfig(),
      sends: "GET /api/app-config",
      fallsBackTo: { value: { plausibleDomain: null, plausibleScriptHost: null, kofiUsername: null } },
    },
  },
  "auth/authApi": {
    requestMagicLink: {
      call: () => auth.requestMagicLink("a@example.com", mitigation),
      sends: "POST /api/magic-links",
      body: { email: "a@example.com", ...mitigation },
      bound: SLOW_BOUND,
      answersNothing: true,
    },
    createSession: { call: () => auth.createSession("t"), sends: "POST /api/sessions", body: { token: "t" } },
    fetchCurrentAccount: { call: () => auth.fetchCurrentAccount(), sends: "GET /api/accounts/me" },
    deleteCurrentSession: {
      call: () => auth.deleteCurrentSession(),
      sends: "DELETE /api/sessions/current",
      answersNothing: true,
    },
  },
  "botMitigation/botMitigation": {
    fetchFormToken: {
      call: () => botMitigation.fetchFormToken(),
      sends: "GET /api/form-tokens",
      fallsBackTo: { value: null },
      attempts: 2,
    },
  },
  "consent/consentApi": {
    recordConsent: {
      call: () => consent.recordConsent("v1"),
      sends: "POST /api/consents",
      body: { termsVersion: "v1" },
      answersNothing: true,
    },
  },
  "discovery/discoveryApi": {
    getDiscovery: { call: () => discovery.getDiscovery({ band: "40m" }), sends: "GET /api/discovery?band=40m" },
  },
  "nets/favoritesApi": {
    favoriteNet: { call: () => favorites.favoriteNet("n"), sends: "PUT /api/favorites/n", answersNothing: true },
    unfavoriteNet: { call: () => favorites.unfavoriteNet("n"), sends: "DELETE /api/favorites/n", answersNothing: true },
    getMyNets: { call: () => favorites.getMyNets("c"), sends: "GET /api/favorites?cursor=c" },
    fetchFavoriteMembership: {
      call: () => favorites.fetchFavoriteMembership(["n"]),
      sends: "GET /api/favorites/membership?ids=n",
    },
  },
  "nets/netsApi": {
    getOwnedNets: { call: () => nets.getOwnedNets("c"), sends: "GET /api/net-definitions?cursor=c" },
    createNetDefinition: {
      call: () => nets.createNetDefinition({ ...scalarFields, connections: [{ kind: "hf" }] }, mitigation),
      sends: "POST /api/net-definitions",
      body: { ...scalarFields, connections: [{ kind: "hf" }], ...mitigation },
    },
    getNetDefinition: { call: () => nets.getNetDefinition("n"), sends: "GET /api/net-definitions/n" },
    updateNetDefinition: {
      call: () => nets.updateNetDefinition("n", scalarFields),
      sends: "PUT /api/net-definitions/n",
      body: scalarFields,
    },
    getNetByToken: { call: () => nets.getNetByToken("t"), sends: "GET /api/net-definitions/by-token/t" },
    setNetConnections: {
      call: () => nets.setNetConnections("n", 3, [{ kind: "hf" }]),
      sends: "PUT /api/net-definitions/n/connections",
      body: { expectedDefinitionVersion: 3, connections: [{ kind: "hf" }] },
    },
    deleteNetDefinition: {
      call: () => nets.deleteNetDefinition("n"),
      sends: "DELETE /api/net-definitions/n",
      answersNothing: true,
    },
    addNetOwner: {
      call: () => nets.addNetOwner("n", "W1AW"),
      sends: "POST /api/net-definitions/n/owners",
      body: { callsign: "W1AW" },
    },
    removeNetOwner: {
      call: () => nets.removeNetOwner("n", "a"),
      sends: "DELETE /api/net-definitions/n/owners/a",
      answersNothing: true,
    },
    setNetSchedule: {
      call: () => nets.setNetSchedule("n", schedule),
      sends: "PUT /api/net-definitions/n/schedule",
      body: schedule,
    },
    getNetSchedule: { call: () => nets.getNetSchedule("n"), sends: "GET /api/net-definitions/n/schedule" },
    clearNetSchedule: {
      call: () => nets.clearNetSchedule("n"),
      sends: "DELETE /api/net-definitions/n/schedule",
      answersNothing: true,
    },
    getNetOccurrences: { call: () => nets.getNetOccurrences("n"), sends: "GET /api/net-definitions/n/occurrences" },
    getDeliveryConfig: { call: () => nets.getDeliveryConfig("n"), sends: "GET /api/net-definitions/n/delivery-config" },
    setDeliveryConfig: {
      call: () => nets.setDeliveryConfig("n", delivery),
      sends: "PUT /api/net-definitions/n/delivery-config",
      body: delivery,
    },
    clearDeliveryConfig: {
      call: () => nets.clearDeliveryConfig("n"),
      sends: "DELETE /api/net-definitions/n/delivery-config",
      answersNothing: true,
    },
  },
  "profile/accountDeletionApi": {
    deleteAccount: {
      call: () => accountDeletion.deleteAccount(),
      sends: "DELETE /api/accounts/me",
      answersNothing: true,
    },
  },
  "profile/callsignApi": {
    setCallsign: {
      call: () => callsign.setCallsign("W1AW"),
      sends: "PUT /api/accounts/me/callsign",
      body: { callsign: "W1AW" },
    },
  },
  "profile/checkInHistoryApi": {
    fetchRecentCheckIns: {
      call: () => checkInHistory.fetchRecentCheckIns("c"),
      sends: "GET /api/accounts/me/check-ins?limit=10&cursor=c",
    },
  },
  "profile/emailChangeApi": {
    requestEmailChange: {
      call: () => emailChange.requestEmailChange("b@example.com"),
      sends: "POST /api/accounts/me/email-change",
      body: { email: "b@example.com" },
      bound: SLOW_BOUND,
      answersNothing: true,
    },
    confirmEmailChange: {
      call: () => emailChange.confirmEmailChange("t"),
      sends: "POST /api/email-changes",
      body: { token: "t" },
      bound: SLOW_BOUND,
    },
  },
  "profile/profileApi": {
    updateProfile: {
      call: () => profile.updateProfile({ grid: null }),
      sends: "PUT /api/accounts/me/profile",
      body: { grid: null },
    },
    uploadAvatar: {
      call: () => profile.uploadAvatar(new File(["x"], "a.png")),
      sends: "POST /api/accounts/me/avatar",
      body: "multipart",
      bound: SLOW_BOUND,
    },
    removeAvatar: { call: () => profile.removeAvatar(), sends: "DELETE /api/accounts/me/avatar" },
  },
  "profile/qrzCredentialsApi": {
    setQrzCredentials: {
      call: () => qrz.setQrzCredentials("W1AW", "p"),
      sends: "PUT /api/accounts/me/qrz-credentials",
      body: { callsign: "W1AW", password: "p" },
      answersNothing: true,
    },
    clearQrzCredentials: {
      call: () => qrz.clearQrzCredentials(),
      sends: "DELETE /api/accounts/me/qrz-credentials",
      answersNothing: true,
    },
  },
  "session/sessionApi": {
    getSession: { call: () => session.getSession("s"), sends: "GET /api/net-sessions/s" },
    getEventsSince: { call: () => session.getEventsSince("s", 1), sends: "GET /api/net-sessions/s/events?since=1" },
    startSession: {
      call: () => session.startSession({ definitionId: "d" }),
      sends: "POST /api/net-sessions",
      body: { definitionId: "d" },
    },
    changeFrequency: {
      call: () => session.changeFrequency("s", "c", "14.230"),
      sends: "POST /api/net-sessions/s/frequency",
      body: { connectionId: "c", operatingFrequency: "14.230" },
    },
    addCheckIn: {
      call: () => session.addCheckIn("s", { callsign: "W1AW" }),
      sends: "POST /api/net-sessions/s/check-ins",
      body: { callsign: "W1AW" },
    },
    lookupRosterMemory: {
      call: () => session.lookupRosterMemory("s", "W1AW"),
      sends: "GET /api/net-sessions/s/roster-memory?callsign=W1AW",
      fallsBackTo: { value: null },
    },
    lookupCheckInAutofill: {
      call: () => session.lookupCheckInAutofill("s", "W1AW"),
      sends: "GET /api/net-sessions/s/check-in-autofill?callsign=W1AW",
      fallsBackTo: { value: { name: null, location: null, outcome: "unavailable", source: null } },
    },
    getPublicSession: { call: () => session.getPublicSession("s"), sends: "GET /api/net-sessions/s/live" },
    getPublicEventsSince: {
      call: () => session.getPublicEventsSince("s", 1),
      sends: "GET /api/net-sessions/s/live/events?since=1",
    },
    updateCheckIn: {
      call: () => session.updateCheckIn("s", "c", { callsign: "W1AW", traffic: null, expectedVersion: 1 }),
      sends: "PUT /api/net-sessions/s/check-ins/c",
      body: { callsign: "W1AW", traffic: null, expectedVersion: 1 },
    },
    reorderRoster: {
      call: () => session.reorderRoster("s"),
      sends: "POST /api/net-sessions/s/reorder",
      body: { by: "precedence" },
    },
    setRosterOrderMode: {
      call: () => session.setRosterOrderMode("s", "manual"),
      sends: "POST /api/net-sessions/s/roster-order-mode",
      body: { mode: "manual" },
    },
    setWorkedStation: {
      call: () => session.setWorkedStation("s", "c", 1),
      sends: "POST /api/net-sessions/s/worked-station",
      body: { checkInId: "c", expectedRollSeq: 1 },
    },
    advance: {
      call: () => session.advance("s", { outcome: "worked", from: null, to: null, expectedRollSeq: 1 }),
      sends: "POST /api/net-sessions/s/advance",
      body: { outcome: "worked", from: null, to: null, expectedRollSeq: 1 },
    },
    back: {
      call: () => session.back("s", { to: "c", restore: { outcome: "none", attempts: 0 }, expectedRollSeq: 1 }),
      sends: "POST /api/net-sessions/s/back",
      body: { to: "c", restore: { outcome: "none", attempts: 0 }, expectedRollSeq: 1 },
    },
    startRound: {
      call: () => session.startRound("s", 1),
      sends: "POST /api/net-sessions/s/start-round",
      body: { expectedRollSeq: 1 },
    },
    setNetNote: {
      call: () => session.setNetNote("s", null),
      sends: "PUT /api/net-sessions/s/net-note",
      body: { note: null },
    },
    removeCheckIn: {
      call: () => session.removeCheckIn("s", "c", 1),
      sends: "DELETE /api/net-sessions/s/check-ins/c",
      body: { expectedVersion: 1 },
    },
    moderateCheckIn: {
      call: () => session.moderateCheckIn("s", "c", { block: false, expectedVersion: 1 }),
      sends: "POST /api/net-sessions/s/check-ins/c/moderate",
      body: { block: false, expectedVersion: 1 },
    },
    acquireLock: { call: () => session.acquireLock("s", "c"), sends: "POST /api/net-sessions/s/check-ins/c/lock" },
    releaseLock: {
      call: () => session.releaseLock("s", "c"),
      sends: "DELETE /api/net-sessions/s/check-ins/c/lock",
      answersNothing: true,
    },
    listRoles: { call: () => session.listRoles("s"), sends: "GET /api/net-sessions/s/roles" },
    grantRole: {
      call: () => session.grantRole("s", { callsign: "W1AW", role: "relay" }),
      sends: "POST /api/net-sessions/s/roles",
      body: { callsign: "W1AW", role: "relay" },
    },
    revokeRole: {
      call: () => session.revokeRole("s", "a"),
      sends: "DELETE /api/net-sessions/s/roles/a",
      answersNothing: true,
    },
    closeSession: { call: () => session.closeSession("s"), sends: "POST /api/net-sessions/s/close" },
    handOffControl: {
      call: () => session.handOffControl("s", "a"),
      sends: "POST /api/net-sessions/s/handoff",
      body: { targetAccountId: "a" },
    },
    claimControl: { call: () => session.claimControl("s"), sends: "POST /api/net-sessions/s/claim-control" },
    arrangeRoster: {
      call: () => session.arrangeRoster("s", { order: ["c"], expectedOrderSeq: 1 }),
      sends: "PUT /api/net-sessions/s/roster-order",
      body: { order: ["c"], expectedOrderSeq: 1 },
    },
  },
};

const MAKES_NO_REQUEST: ReadonlySet<string> = new Set([
  "appConfig/appConfigApi.plausibleEndpoint",
  "auth/authApi.ProblemError",
  "botMitigation/botMitigation.withBotMitigation",
  "discovery/discoveryApi.discoverySearchParams",
  "discovery/discoveryApi.filtersFromSearchParams",
  "nets/netsApi.formatFrequencyMhz",
  "nets/netsApi.hzToMhz",
  "nets/netsApi.mhzToHz",
  "nets/netsApi.parseMhz",
  "profile/dataExportApi.exportUrl",
  "profile/profileApi.effectiveAvatarUrl",
  "session/sessionApi.exportUrl",
]);

const rows: ReadonlyArray<readonly [string, Row]> = Object.entries(REQUESTS).flatMap(([module, requests]) =>
  Object.entries(requests).map(([name, row]) => [`${module}.${name}`, row] as const),
);

// The one status each of these takes as an answer and not as a failure, and what it then resolves to.
const NOT_A_FAILURE: ReadonlyArray<readonly [string, number, null | undefined]> = [
  ["auth/authApi.fetchCurrentAccount", 401, null],
  ["auth/authApi.deleteCurrentSession", 401, undefined],
  ["nets/netsApi.getNetSchedule", 204, null],
  ["profile/accountDeletionApi.deleteAccount", 401, undefined],
  ["session/sessionApi.getSession", 401, null],
  ["session/sessionApi.getPublicSession", 404, null],
  ["session/sessionApi.releaseLock", 401, undefined],
  ["session/sessionApi.releaseLock", 404, undefined],
];

const rowNamed: ReadonlyMap<string, Row> = new Map(rows);

const refusals: ReadonlyArray<readonly [string, number, Row]> = rows.flatMap(([name, row]) =>
  [401, 404]
    .filter((status) => !NOT_A_FAILURE.some(([taker, taken]) => taker === name && taken === status))
    .map((status) => [name, status, row] as const),
);

/** Runs `row` against the stubbed `fetch` and checks it settles at its bound, never earlier. */
async function expectSettlesAtBound({ call, bound = DEFAULT_BOUND, attempts = 1, fallsBackTo }: Row): Promise<void> {
  const outcome: Outcome = track(call);
  await vi.advanceTimersByTimeAsync(bound * attempts - 1);
  expect(outcome.settled).toBe(false);

  await vi.advanceTimersByTimeAsync(1);

  if (fallsBackTo === undefined) {
    expect(outcome.error).toBeInstanceOf(auth.ProblemError);
    expect((outcome.error as auth.ProblemError).problem).toEqual({ type: "/errors/request-timeout", status: 0 });
  } else {
    expect(outcome).toEqual({ settled: true, value: fallsBackTo.value });
  }
  expect(vi.getTimerCount()).toBe(0);
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("every request a feature module makes", () => {
  it.each(rows)("%s settles at its bound when the server never answers, and is not sent again", async (_, row) => {
    const { bound = DEFAULT_BOUND, attempts = 1 } = row;
    const fetchMock = routedFetch();
    vi.stubGlobal("fetch", fetchMock);

    await expectSettlesAtBound(row);

    await vi.advanceTimersByTimeAsync(bound * attempts);
    expect(fetchMock).toHaveBeenCalledTimes(attempts);
  });

  it.each(rows.filter(([, row]) => row.answersNothing !== true))(
    "%s settles at its bound when an answer's body never arrives",
    async (_, row) => {
      vi.stubGlobal("fetch", routedFetch(() => "hang-body"));

      await expectSettlesAtBound(row);
    },
  );

  it.each(rows.filter(([, row]) => row.fallsBackTo === undefined))(
    "%s settles at its bound when a refusal's body never arrives",
    async (_, row) => {
      vi.stubGlobal(
        "fetch",
        vi.fn((_url: string, init?: RequestInit) => Promise.resolve(hangingBody(init?.signal, 500))),
      );

      await expectSettlesAtBound(row);
    },
  );

  // A call that never rejects has no use for a refusal's body: it falls back without reading it,
  // which also leaves that body unread for whoever holds the same response.
  it.each(rows.filter(([, row]) => row.fallsBackTo !== undefined))(
    "%s falls back as soon as it is refused, without reading the refusal's body",
    async (_, { call, attempts = 1, fallsBackTo }) => {
      const refusal = new Response(JSON.stringify({ type: "/errors/x", status: 500 }), { status: 500 });
      const fetchMock = vi.fn(() => Promise.resolve(refusal));
      vi.stubGlobal("fetch", fetchMock);

      const outcome = track(call);
      await vi.advanceTimersByTimeAsync(0);

      expect(outcome).toEqual({ settled: true, value: fallsBackTo?.value });
      expect(fetchMock).toHaveBeenCalledTimes(attempts);
      expect(refusal.bodyUsed).toBe(false);
      expect(vi.getTimerCount()).toBe(0);
    },
  );

  it.each(rows.filter(([, row]) => row.answersNothing === true))(
    "%s does not wait for an answer's body, which it never reads",
    async (_, { call }) => {
      vi.stubGlobal("fetch", routedFetch(() => "hang-body"));

      const outcome = track(call);
      await vi.advanceTimersByTimeAsync(0);

      expect(outcome).toEqual({ settled: true, value: undefined });
    },
  );

  it.each(NOT_A_FAILURE)("%s takes a %i as an answer, without reading a body", async (name, status, value) => {
    const { call } = rowNamed.get(name) as Row;
    vi.stubGlobal(
      "fetch",
      vi.fn((_url: string, init?: RequestInit) =>
        Promise.resolve(status === 204 ? new Response(null, { status }) : hangingBody(init?.signal, status)),
      ),
    );

    const outcome = track(call);
    await vi.advanceTimersByTimeAsync(0);

    expect(outcome).toEqual({ settled: true, value });
  });

  it.each(refusals)("%s does not take a %i as an answer", async (_, status, { call, fallsBackTo }) => {
    const refusal = { type: "/errors/x", status };
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(jsonResponse(status, refusal))),
    );

    const outcome = track(call);
    await vi.advanceTimersByTimeAsync(0);

    if (fallsBackTo === undefined) {
      expect(outcome.error).toBeInstanceOf(auth.ProblemError);
      expect((outcome.error as auth.ProblemError).problem).toEqual(refusal);
    } else {
      expect(outcome).toEqual({ settled: true, value: fallsBackTo.value });
    }
  });

  it.each(rows)("%s sends its method, URL, cookie and body", async (_, { call, sends, body }) => {
    const fetchMock = routedFetch();
    vi.stubGlobal("fetch", fetchMock);

    track(call);

    const [url, init] = fetchMock.mock.calls[0];
    expect(`${init?.method ?? "GET"} ${url}`).toBe(sends);
    // "same-origin" is also what an absent option means to a browser.
    expect(init?.credentials ?? "same-origin").toBe("same-origin");
    const contentType = new Headers(init?.headers).get("content-type");
    if (body === undefined || body === "multipart") {
      expect(contentType).toBeNull();
      expect(init?.body instanceof FormData).toBe(body === "multipart");
      expect(init?.body === undefined).toBe(body === undefined);
    } else {
      expect(contentType).toBe("application/json");
      expect(JSON.parse(init?.body as string)).toEqual(body);
    }
  });

  it("names every exported function, so a new one cannot go unchecked", () => {
    const modules = {
      ...import.meta.glob<Record<string, unknown>>("../features/*/*Api.ts", { eager: true }),
      ...import.meta.glob<Record<string, unknown>>("../features/botMitigation/botMitigation.ts", { eager: true }),
    };
    const exported = Object.entries(modules).flatMap(([path, module]) =>
      Object.entries(module)
        .filter(([, value]) => typeof value === "function")
        .map(([name]) => `${path.replace("../features/", "").replace(/\.ts$/, "")}.${name}`),
    );
    const named = [...rows.map(([name]) => name), ...MAKES_NO_REQUEST];

    expect(exported.toSorted()).toEqual(named.toSorted());
  });
});
